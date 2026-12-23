//! Registered-screen dispatch, editor coordination and files.

use super::{
    App, AudioMessage, AudioSlot, ControlMessage, ControlSlot, DeviceId, Dismissal, DragCancelled,
    EditorEvent, EditorFlushResult, EditorMessage, EditorSelection, EditorSlot, EntryId,
    FileDialogKind, FocusId, Key, KeyRoute, LinksConnected, LiveAction, Message, OverlayEntry,
    PathBuf, RootCtx, Screen, ScreenDue, ScreenKey, SettingsMessage, SettingsSlot, Severity, Shell,
    ShellMessage, ShellSlot, Task, Workspace, banner, deck_display_name, window,
};

impl App {
    // ---- slot dispatch ------------------------------------------------
    //
    // A screen unit registers by adding its arm to each of these matches
    // (screens/mod.rs). Until then every slot is `Unregistered`.

    /// Calls the registered shell with its [`RootCtx`], maps its task and
    /// processes its root requests (the registered-slot pattern of
    /// `screens/mod.rs`); nothing while the shell is unregistered.
    pub(super) fn shell_call(
        &mut self,
        call: impl FnOnce(&mut Shell, &mut RootCtx<'_>) -> Task<ShellMessage>,
    ) -> Task<Message> {
        let settings_open = self.settings_sheet_open();
        let shown_device = (self.workspace == Workspace::Control)
            .then(|| self.deck.shown().cloned())
            .flatten();
        let (task, requests) = {
            let (screens, mut ctx) = self.split(ScreenKey::Shell);
            let ShellSlot::Registered(shell) = &mut screens.shell else {
                return Task::none();
            };
            let task = call(shell, &mut ctx);
            (task, ctx.requests)
        };
        let processed = self.process_requests(requests);
        // The header opened the Settings sheet: its section
        // loads what it shows on every opening.
        let opened = if !settings_open && self.settings_sheet_open() {
            self.settings_call(|settings, ctx| {
                settings.opened_for_device(
                    crate::screens::settings::OpenRequest::default(),
                    shown_device,
                    ctx,
                )
            })
        } else {
            Task::none()
        };
        Task::batch([task.map(Message::Shell), processed, opened])
    }

    /// Whether the Settings sheet is in the overlay stack.
    pub(super) fn settings_sheet_open(&self) -> bool {
        self.overlays
            .contains(&EntryId::new(crate::screens::settings::SETTINGS_ENTRY))
    }

    /// Opens Settings on Deck Profiles for `device`/`profile`, with
    /// `opener` taking focus back on close.
    pub(super) fn open_deck_profiles(
        &mut self,
        device: Option<DeviceId>,
        profile: Option<myxstream_ipc::types::Id>,
        opener: Option<FocusId>,
    ) -> Task<Message> {
        let was_open = self.settings_sheet_open();
        if !was_open {
            let key = opener.as_ref().map(|id| id.0.clone()); // clone: the entry records the opener's key.
            let entry = OverlayEntry::new(
                EntryId::new(crate::screens::settings::SETTINGS_ENTRY),
                ScreenKey::Settings,
                crate::models::overlay::OverlayKind::Dialog,
            )
            .route(crate::screens::shell::ids::SETTINGS_ROUTE)
            .opener(opener, key);
            let (_id, task) = self.open_overlay(entry);
            if !self.settings_sheet_open() {
                return task;
            }
            let selected_device = device.clone(); // clone: the settings route and preselection own the same device id.
            let entered = self.settings_call(|settings, ctx| {
                settings.opened_for_device(
                    crate::screens::settings::OpenRequest {
                        deck_profiles: Some((device, profile)),
                    },
                    selected_device,
                    ctx,
                )
            });
            return Task::batch([task, entered]);
        }
        let selected_device = device.clone(); // clone: the settings route and preselection own the same device id.
        self.settings_call(|settings, ctx| {
            settings.opened_for_device(
                crate::screens::settings::OpenRequest {
                    deck_profiles: Some((device, profile)),
                },
                selected_device,
                ctx,
            )
        })
    }

    /// Opens Settings → Devices with the shared virtual-deck creation
    /// dialogue, whether invoked from the empty Control Desk or from Settings.
    fn open_add_virtual(&mut self) -> Task<Message> {
        if !self.settings_sheet_open() {
            let opener = FocusId(crate::screens::control_desk::ADD_VIRTUAL_FOCUS.to_owned());
            let entry = OverlayEntry::new(
                EntryId::new(crate::screens::settings::SETTINGS_ENTRY),
                ScreenKey::Settings,
                crate::models::overlay::OverlayKind::Dialog,
            )
            .route(crate::screens::shell::ids::SETTINGS_ROUTE)
            .opener(Some(opener.clone()), Some(opener.0)); // clone: focus restoration and the entry each own the opener.
            let (_id, task) = self.open_overlay(entry);
            if !self.settings_sheet_open() {
                return task;
            }
            let dialog_task =
                self.settings_call(crate::screens::settings::Settings::open_add_virtual);
            return Task::batch([task, dialog_task]);
        }
        self.settings_call(crate::screens::settings::Settings::open_add_virtual)
    }

    /// Calls the registered Settings screen with its root context.
    pub(super) fn settings_call(
        &mut self,
        call: impl FnOnce(
            &mut crate::screens::settings::Settings,
            &mut RootCtx<'_>,
        ) -> Task<SettingsMessage>,
    ) -> Task<Message> {
        let (task, requests) = {
            let (screens, mut ctx) = self.split(ScreenKey::Settings);
            let SettingsSlot::Registered(settings) = &mut screens.settings else {
                return Task::none();
            };
            let task = call(settings, &mut ctx);
            (task, ctx.requests)
        };
        Task::batch([task.map(Message::Settings), self.process_requests(requests)])
    }

    /// Calls the registered Audio Desk with its root context.
    pub(super) fn audio_call(
        &mut self,
        call: impl FnOnce(
            &mut crate::screens::audio_desk::AudioDesk,
            &mut RootCtx<'_>,
        ) -> Task<AudioMessage>,
    ) -> Task<Message> {
        let (task, requests) = {
            let (screens, mut ctx) = self.split(ScreenKey::Audio);
            let AudioSlot::Registered(screen) = &mut screens.audio;
            let task = call(screen, &mut ctx);
            (task, ctx.requests)
        };
        Task::batch([task.map(Message::Audio), self.process_requests(requests)])
    }

    /// Calls the shared Settings-owned B3/B4 component with the Control
    /// screen's root context, so its deadlines and overlay ownership stay
    /// with the host that mounted it.
    fn settings_control_call(
        &mut self,
        call: impl FnOnce(
            &mut crate::screens::settings::Settings,
            &mut RootCtx<'_>,
        ) -> Task<SettingsMessage>,
    ) -> Task<Message> {
        let (task, requests) = {
            let (screens, mut ctx) = self.split(ScreenKey::Control);
            let SettingsSlot::Registered(settings) = &mut screens.settings else {
                return Task::none();
            };
            let task = call(settings, &mut ctx);
            (task, ctx.requests)
        };
        Task::batch([task.map(Message::Settings), self.process_requests(requests)])
    }

    pub(super) fn control_route_open(&self) -> bool {
        match &self.screens.settings {
            SettingsSlot::Registered(settings) => settings.control_route_open(),
            SettingsSlot::Unregistered => false,
        }
    }

    /// The shell's banner live region after a link event.
    pub(super) fn shell_links_changed(&mut self) -> Task<Message> {
        let connected = LinksConnected {
            audio: self.audio_connected,
            deck: self.deck.model().is_connected(),
        };
        let banner = banner::from_models(self.audio.model(), self.deck.model(), connected);
        let notification = match banner.as_ref() {
            None => self.notification(
                "store-health".to_owned(),
                "Storage health".to_owned(),
                String::new(),
                Severity::Info,
                false,
            ),
            Some(problem) => self.notification(
                "store-health".to_owned(),
                "Storage health".to_owned(),
                problem.text.clone(), // clone: the notification model owns the projected health text.
                if problem.failed {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                true,
            ),
        };
        let announce = self.shell_call(|shell, ctx| {
            shell.links_changed(banner, ctx);
            Task::none()
        });
        Task::batch([notification, announce])
    }

    pub(super) fn control_update(&mut self, message: ControlMessage) -> Task<Message> {
        let departure = if matches!(
            message,
            ControlMessage::ActionsTab(_)
                | ControlMessage::ActionSearch(_)
                | ControlMessage::ActionTree(_)
                | ControlMessage::AssignHighlighted
        ) {
            self.leave_control_editor()
        } else {
            Task::none()
        };
        let update = self.control_call(|screen, ctx| screen.update(message, ctx));
        Task::batch([departure, update])
    }

    /// Calls the registered editor, then publishes its complete host state
    /// and drains its typed events before the next frame is drawn.
    pub(super) fn editor_call(
        &mut self,
        call: impl FnOnce(
            &mut crate::screens::control_editor::State,
            &mut RootCtx<'_>,
        ) -> Task<EditorMessage>,
    ) -> Task<Message> {
        let control_editor_owned = self.control_editor_owned;
        let (task, requests, events, dirty, invalid, awaiting, writing, conflict, editor_notice) = {
            let (screens, mut ctx) = self.split(ScreenKey::Editor);
            let EditorSlot::Registered(editor) = &mut screens.editor else {
                return Task::none();
            };
            let task = call(editor, &mut ctx);
            // Standalone editor hosts own and drain their event queue. The
            // product Control bridge does so only after it mounted the
            // current desk selection.
            let events = if control_editor_owned {
                editor.take_events()
            } else {
                Vec::new()
            };
            let (awaiting, conflict) = match editor.save_state() {
                crate::screens::control_editor::SaveState::Saving
                | crate::screens::control_editor::SaveState::AwaitingEcho => (true, false),
                crate::screens::control_editor::SaveState::Conflict => (false, true),
                _ => (false, false),
            };
            let editor_notice = match editor.save_state() {
                crate::screens::control_editor::SaveState::Error(error) => {
                    Some((
                        error.clone(), // clone: the root notification outlives this editor-state borrow.
                        Severity::Error,
                        false,
                    ))
                }
                crate::screens::control_editor::SaveState::Conflict => Some((
                    "This control changed elsewhere. Reload it before saving.".to_owned(),
                    Severity::Warning,
                    true,
                )),
                crate::screens::control_editor::SaveState::Offline => {
                    let deck = ctx.deck();
                    let name = deck
                        .shown()
                        .and_then(|shown| deck.model().device(shown))
                        .map(deck_display_name);
                    Some((
                        name.map_or_else(
                            || "The Control Deck is offline.".to_owned(),
                            |name| format!("{name} is offline."),
                        ),
                        Severity::Warning,
                        true,
                    ))
                }
                _ => None,
            };
            let writing = editor.writes_pending_on(ctx.deck().shown());
            (
                task,
                ctx.requests,
                events,
                editor.dirty() || editor.has_pending_draft_commit(),
                editor.invalid(),
                awaiting,
                writing,
                conflict,
                editor_notice,
            )
        };
        let notification = if self.editor_notice == editor_notice {
            Task::none()
        } else {
            // clone: root state remembers the announcement after the task owns its text.
            self.editor_notice.clone_from(&editor_notice);
            // No notice clears the editor's notification once, when the
            // standing editor state actually changes.
            let (text, severity, persistent) =
                editor_notice.unwrap_or((String::new(), Severity::Info, false));
            self.notification(
                "control-editor".to_owned(),
                "Control Editor".to_owned(),
                text,
                severity,
                persistent,
            )
        };
        let mut tasks = vec![
            task.map(Message::Editor),
            self.process_requests(requests),
            notification,
        ];
        for event in [
            EditorEvent::Dirty(dirty),
            EditorEvent::Invalid(invalid),
            EditorEvent::AwaitingEcho(awaiting),
            EditorEvent::Conflict(conflict),
            EditorEvent::Writing(writing),
        ] {
            tasks.push(self.control_editor_event(event));
        }
        for event in events {
            if let EditorEvent::RouteRequested(route) = &event {
                let route = route.clone(); // clone: Settings owns the mounted route.
                tasks.push(self.settings_control_call(|settings, ctx| {
                    settings.mount_control_route(route, ctx)
                }));
            }
            tasks.push(self.control_editor_event(event));
        }
        Task::batch(tasks)
    }

    fn control_editor_event(&mut self, event: EditorEvent) -> Task<Message> {
        self.control_call(|screen, ctx| screen.update(ControlMessage::EditorEvent(event), ctx))
    }

    fn sync_control_editor(
        &mut self,
        selection: Option<EditorSelection>,
        live_face: Option<(
            myxstream_widgets::deck::FaceImage,
            myxstream_ipc::types::Revision,
        )>,
        retain_closing_snapshot: bool,
    ) -> Task<Message> {
        let (live_face, live_revision) = live_face.unzip();
        let current = match &self.screens.editor {
            EditorSlot::Registered(editor) => editor.selection().cloned(),
            EditorSlot::Unregistered => return Task::none(),
        };
        let same_slot = match (&current, &selection) {
            (Some(current), Some(next)) => {
                current.device == next.device
                    && current.profile == next.profile
                    && current.page == next.page
                    && current.slot == next.slot
                    && current.child == next.child
                    && current.stage == next.stage
            }
            (None, None) => true,
            _ => false,
        };
        if retain_closing_snapshot && current.is_some() {
            if let EditorSlot::Registered(editor) = &mut self.screens.editor {
                editor.set_host_live_face_at(live_face, live_revision);
            }
            return Task::none();
        }
        if same_slot {
            if selection.is_none() {
                self.control_editor_owned = false;
                return Task::none();
            }
            let behind = if let EditorSlot::Registered(editor) = &mut self.screens.editor {
                editor.set_host_live_face_at(live_face, live_revision);
                editor.behind(self.deck.model())
            } else {
                false
            };
            // The Control Desk applied a reply that changes the
            // mounted control (a picker drop's `liveEdit`). The editor takes
            // it in this update, as it would deckd's notification, so the
            // view that closes the picker shows the placed control.
            return if behind {
                self.editor_call(|editor, ctx| editor.update(EditorMessage::ModelChanged, ctx))
            } else {
                Task::none()
            };
        }
        match &selection {
            Some(_) => self.control_editor_owned = true,
            None if !self.control_editor_owned => return Task::none(),
            None => {}
        }
        // The editor now shows another slot: the same focus id can name a
        // different control ("Key title" or "Control title"), so the
        // recorded name is read again.
        self.footer.clear_focus_label();
        let unmounting = selection.is_none();
        let task = self.editor_call(move |editor, ctx| {
            if let Some(selection) = selection {
                let task = editor.mount_from_host(selection, ctx);
                editor.set_host_live_face_at(live_face, live_revision);
                task
            } else {
                editor.unmount_from_host(ctx)
            }
        });
        if unmounting {
            self.control_editor_owned = false;
        }
        let layout = self.window_resized(self.window_size);
        Task::batch([task, layout])
    }

    fn flush_control_editor(&mut self) -> Task<Message> {
        use crate::screens::control_editor::SaveState;

        let (task, requests, result) = {
            let (screens, mut ctx) = self.split(ScreenKey::Editor);
            let EditorSlot::Registered(editor) = &mut screens.editor else {
                return self.control_flush_result(EditorFlushResult::Refused);
            };
            let (task, result) = if editor.should_leave_immediately()
                || editor.save_state() == &SaveState::AwaitingEcho
            {
                let task = editor.leave_unsettled_form(&mut ctx);
                let result = if editor.writes_pending_on(ctx.deck().shown()) {
                    EditorFlushResult::Writing
                } else {
                    EditorFlushResult::Departed
                };
                (task, result)
            } else if editor.save_state() == &SaveState::Conflict {
                (Task::none(), EditorFlushResult::Refused)
            } else {
                let task = editor.flush_for_navigation(&mut ctx);
                match editor.save_state() {
                    SaveState::Invalid(_) => (
                        Task::batch([task, editor.leave_unsettled_form(&mut ctx)]),
                        EditorFlushResult::Departed,
                    ),
                    SaveState::Saving => (task, EditorFlushResult::Staged),
                    _ => (task, EditorFlushResult::Refused),
                }
            };
            (task, ctx.requests, result)
        };
        let requests = self.process_requests(requests);
        let completed = self.control_flush_result(result);
        let writing = if result == EditorFlushResult::Staged {
            self.control_editor_event(EditorEvent::Writing(true))
        } else {
            Task::none()
        };
        Task::batch([task.map(Message::Editor), requests, completed, writing])
    }

    fn control_flush_result(&mut self, result: EditorFlushResult) -> Task<Message> {
        self.control_update(ControlMessage::EditorFlushCompleted(result))
    }

    pub(super) fn leave_control_editor(&mut self) -> Task<Message> {
        if !self.control_editor_owned {
            return Task::none();
        }
        self.editor_call(|editor, ctx| {
            if editor.should_leave_immediately() {
                editor.leave_unsettled_form(ctx)
            } else {
                Task::none()
            }
        })
    }

    /// Calls the registered Control screen and consumes either cross-screen
    /// request it raised. Root-delivered keys call the screen directly rather
    /// than returning through `Message::Control`, so they share this exit path
    /// with ordinary Control messages.
    pub(super) fn control_call(
        &mut self,
        call: impl FnOnce(
            &mut crate::screens::control_desk::ControlDesk,
            &mut RootCtx<'_>,
        ) -> Task<ControlMessage>,
    ) -> Task<Message> {
        let (
            task,
            requests,
            route,
            settings_request,
            selection,
            live_face,
            flush_editor,
            editor_closing,
        ) = {
            let (screens, mut ctx) = self.split(ScreenKey::Control);
            match &mut screens.control {
                ControlSlot::Unregistered => (
                    Task::none(),
                    Vec::new(),
                    None,
                    None,
                    None,
                    None,
                    false,
                    false,
                ),
                ControlSlot::Registered(screen) => {
                    let task = call(screen, &mut ctx);
                    screen.settle_sidebars(&mut ctx);
                    let selection = screen.drawn_editor_selection().cloned();
                    let live_face = selection
                        .as_ref()
                        .and_then(|selection| screen.live_editor_face(selection));
                    (
                        task,
                        ctx.requests,
                        screen.take_route_sheet(),
                        screen.take_settings_request(),
                        selection,
                        live_face,
                        screen.take_editor_flush_request(),
                        screen.editor_closing(),
                    )
                }
            }
        };
        let requests = self.process_requests(requests);
        let route = route.map_or_else(Task::none, |route| {
            self.settings_control_call(|settings, ctx| settings.mount_control_route(route, ctx))
        });
        let settings = settings_request.map_or_else(Task::none, |request| match request {
            crate::screens::control_desk::SettingsRequest::DeckProfiles { device, profile } => self
                .open_deck_profiles(
                    Some(device),
                    profile,
                    Some(FocusId(
                        crate::screens::control_desk::PROFILES_FOCUS.to_owned(),
                    )),
                ),
            crate::screens::control_desk::SettingsRequest::AddVirtual => self.open_add_virtual(),
        });
        let editor = self.sync_control_editor(selection, live_face, editor_closing);
        let flush = if flush_editor {
            self.flush_control_editor()
        } else {
            Task::none()
        };
        Task::batch([
            task.map(Message::Control),
            requests,
            route,
            settings,
            editor,
            flush,
        ])
    }

    pub(super) fn screen_key(&mut self, screen: ScreenKey, route: &KeyRoute) -> Task<Message> {
        let control_clipboard_chord = matches!(
            route,
            KeyRoute::Key { chord, .. }
                if chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && !chord.modifiers.logo()
                    && matches!(&chord.key, Key::Character(character) if character.eq_ignore_ascii_case("c") || character.eq_ignore_ascii_case("v"))
        );
        if screen == ScreenKey::Control && self.text_input_focused && control_clipboard_chord {
            return Task::none();
        }
        if screen == ScreenKey::Control && self.control_route_open() {
            // clone: the shared route's asynchronous task owns the key.
            let route = route.clone();
            return self.settings_control_call(|settings, ctx| {
                settings.legacy_key(&route, ctx).unwrap_or_else(Task::none)
            });
        }
        let inline_editor_key = matches!(
            route,
            KeyRoute::Key { chord, focused }
                if matches!(&chord.key, Key::Character(value) if value == "1" || value == "2")
                    && !chord.modifiers.control()
                    && !chord.modifiers.alt()
                    && focused.as_ref().is_none_or(|id| id.0 != "controlActionSearch")
        );
        let inline_live_title_escape = matches!(route, KeyRoute::Escape)
            && self
                .focus
                .focused()
                .is_some_and(|id| id.0 == "editor.title");
        // A tray's container and child panels, and the docked editor's
        // schema fields (`field.*`), belong to the registered editor, so
        // keyboard and assistive routes for their controls must reach that
        // owner rather than the Control Desk behind it.
        let tray_editor_route = matches!(
            route,
            KeyRoute::Activate { target, .. } | KeyRoute::SetValue { target, .. }
                if target.0.starts_with("editor.") || target.0.starts_with("field.")
        ) && matches!(&self.screens.editor, EditorSlot::Registered(editor) if editor.selection().is_some());
        if screen == ScreenKey::Control && tray_editor_route {
            let route = route.clone(); // clone: the editor call owns its routed key.
            return self.editor_call(|editor, ctx| editor.key(route, ctx));
        }
        if screen == ScreenKey::Control
            && ((inline_editor_key && !self.text_input_focused) || inline_live_title_escape)
            && matches!(&self.screens.editor, EditorSlot::Registered(editor) if editor.selection().is_some())
        {
            let route = route.clone(); // clone: the editor call owns its routed key.
            return self.editor_call(|editor, ctx| editor.key(route, ctx));
        }
        match screen {
            ScreenKey::Shell => {
                let route = route.clone(); // clone: the async screen task owns its route key.
                self.shell_call(|shell, ctx| shell.key(route, ctx))
            }
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let route = route.clone(); // clone: routing needs the value after the slot borrow ends.
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task = screen.key(route, &mut ctx);
                        (task, ctx.requests)
                    };
                    Task::batch([task.map(Message::Audio), self.process_requests(requests)])
                }
            },
            ScreenKey::Control => {
                let route = route.clone(); // clone: the screen owns its route key.
                self.control_call(|screen, ctx| screen.key(route, ctx))
            }
            ScreenKey::Editor => {
                let route = route.clone(); // clone: the editor call owns its routed key.
                self.editor_call(|editor, ctx| editor.key(route, ctx))
            }
            ScreenKey::Settings => {
                // clone: the async screen task owns its route key.
                let route = route.clone();
                self.settings_call(|settings, ctx| settings.key(route, ctx))
            }
        }
    }

    pub(super) fn screen_pointer_enter(&mut self, screen: ScreenKey) -> Task<Message> {
        match screen {
            ScreenKey::Audio => {
                let (task, requests) = {
                    let (screens, mut ctx) = self.split(ScreenKey::Audio);
                    let AudioSlot::Registered(screen) = &mut screens.audio;
                    let task = screen.pointer_enter(&mut ctx);
                    (task, ctx.requests)
                };
                Task::batch([task.map(Message::Audio), self.process_requests(requests)])
            }
            ScreenKey::Control => self.control_call(Screen::pointer_enter),
            ScreenKey::Shell | ScreenKey::Editor | ScreenKey::Settings => Task::none(),
        }
    }

    /// A screen's typed deadline (`RootCtx::schedule`) is due: delivered
    /// through `Screen::due` of the screen that scheduled it.
    pub(super) fn screen_due(&mut self, screen: ScreenKey, due: ScreenDue) -> Task<Message> {
        if screen == ScreenKey::Control && self.control_route_open() {
            return self.settings_control_call(|settings, ctx| settings.control_due(due, ctx));
        }
        match screen {
            ScreenKey::Shell => self.shell_call(|shell, ctx| shell.due(due, ctx)),
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task = screen.due(due, &mut ctx);
                        (task, ctx.requests)
                    };
                    Task::batch([task.map(Message::Audio), self.process_requests(requests)])
                }
            },
            ScreenKey::Control => match &mut self.screens.control {
                ControlSlot::Unregistered => Task::none(),
                ControlSlot::Registered(_) => {
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    let task = match &mut screens.control {
                        ControlSlot::Registered(screen) => screen.due(due, &mut ctx),
                        ControlSlot::Unregistered => Task::none(),
                    };
                    let requests = ctx.requests;
                    Task::batch([task.map(Message::Control), self.process_requests(requests)])
                }
            },
            ScreenKey::Editor => self.editor_call(|editor, ctx| editor.due(due, ctx)),
            ScreenKey::Settings => self.settings_call(|settings, ctx| settings.due(due, ctx)),
        }
    }

    pub(super) fn screen_shortcut(
        &mut self,
        screen: ScreenKey,
        action: LiveAction,
    ) -> Task<Message> {
        match screen {
            ScreenKey::Shell => self.shell_call(|shell, ctx| shell.shortcut(action, ctx)),
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task = screen.shortcut(action, &mut ctx);
                        (task, ctx.requests)
                    };
                    Task::batch([task.map(Message::Audio), self.process_requests(requests)])
                }
            },
            ScreenKey::Control => match &mut self.screens.control {
                ControlSlot::Unregistered => Task::none(),
                ControlSlot::Registered(_) => {
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    let task = match &mut screens.control {
                        ControlSlot::Registered(screen) => screen.shortcut(action, &mut ctx),
                        ControlSlot::Unregistered => Task::none(),
                    };
                    let requests = ctx.requests;
                    Task::batch([task.map(Message::Control), self.process_requests(requests)])
                }
            },
            ScreenKey::Editor => self.editor_call(|editor, ctx| editor.shortcut(action, ctx)),
            ScreenKey::Settings => {
                self.settings_call(|settings, ctx| settings.shortcut(action, ctx))
            }
        }
    }

    pub(super) fn screen_dismissed(&mut self, dismissal: &Dismissal) -> Task<Message> {
        if dismissal.owner == ScreenKey::Control && self.control_route_open() {
            let entry = dismissal.entry.clone(); // clone: the shared route owns its dismissal id.
            let reason = dismissal.reason;
            return self.settings_control_call(|settings, ctx| {
                settings
                    .legacy_dismissed(&entry, reason, ctx)
                    .unwrap_or_else(Task::none)
            });
        }
        match dismissal.owner {
            ScreenKey::Shell => self.shell_call(|shell, ctx| {
                shell.overlay_dismissed(&dismissal.entry, dismissal.reason, ctx)
            }),
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task =
                            screen.overlay_dismissed(&dismissal.entry, dismissal.reason, &mut ctx);
                        (task, ctx.requests)
                    };
                    Task::batch([task.map(Message::Audio), self.process_requests(requests)])
                }
            },
            ScreenKey::Control => match &mut self.screens.control {
                ControlSlot::Unregistered => Task::none(),
                ControlSlot::Registered(_) => {
                    let entry = dismissal.entry.clone(); // clone: dispatch owns the dismissal id.
                    let reason = dismissal.reason;
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    let task = match &mut screens.control {
                        ControlSlot::Registered(screen) => {
                            let task = screen.overlay_dismissed(&entry, reason, &mut ctx);
                            screen.settle_sidebars(&mut ctx);
                            task
                        }
                        ControlSlot::Unregistered => Task::none(),
                    };
                    let requests = ctx.requests;
                    Task::batch([task.map(Message::Control), self.process_requests(requests)])
                }
            },
            ScreenKey::Editor => {
                let entry = dismissal.entry.clone(); // clone: the editor call owns its overlay id.
                let reason = dismissal.reason;
                self.editor_call(|editor, ctx| editor.overlay_dismissed(&entry, reason, ctx))
            }
            ScreenKey::Settings => self.settings_call(|settings, ctx| {
                settings.overlay_dismissed(&dismissal.entry, dismissal.reason, ctx)
            }),
        }
    }

    pub(super) fn drag_cancelled(&mut self, cancelled: DragCancelled) -> Task<Message> {
        tracing::debug!(reason = cancelled.reason.text(), "drag cancelled");
        match cancelled.screen {
            ScreenKey::Shell => {
                self.shell_call(|shell, ctx| shell.drag_cancelled(cancelled.reason, ctx))
            }
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task = screen.drag_cancelled(cancelled.reason, &mut ctx);
                        (task, ctx.requests)
                    };
                    Task::batch([task.map(Message::Audio), self.process_requests(requests)])
                }
            },
            ScreenKey::Control => match &mut self.screens.control {
                ControlSlot::Unregistered => Task::none(),
                ControlSlot::Registered(_) => {
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    let task = match &mut screens.control {
                        ControlSlot::Registered(screen) => {
                            let task = screen.drag_cancelled(cancelled.reason, &mut ctx);
                            screen.settle_sidebars(&mut ctx);
                            task
                        }
                        ControlSlot::Unregistered => Task::none(),
                    };
                    let requests = ctx.requests;
                    Task::batch([task.map(Message::Control), self.process_requests(requests)])
                }
            },
            ScreenKey::Editor => {
                self.editor_call(|editor, ctx| editor.drag_cancelled(cancelled.reason, ctx))
            }
            ScreenKey::Settings => {
                self.settings_call(|settings, ctx| settings.drag_cancelled(cancelled.reason, ctx))
            }
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the registered screens' `file_chosen` take the kind and path; remove when one does"
    )]
    pub(super) fn file_chosen(
        &mut self,
        owner: ScreenKey,
        entry: Option<EntryId>,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        refused: bool,
    ) -> Task<Message> {
        // End the native child, activate the window, return focus to the
        // opener.
        let mut tasks = Vec::new();
        if let Some(entry) = &entry {
            let _ended = self.overlays.end_native_child(entry);
        }
        if let Some(id) = self.window {
            tasks.push(window::gain_focus(id));
        }
        if path.is_none() {
            tracing::debug!(?owner, "file chooser closed without a file");
        }
        if owner == ScreenKey::Control && self.control_route_open() {
            let shared = self.settings_control_call(|settings, ctx| {
                settings
                    .legacy_file(kind, path, refused, ctx)
                    .unwrap_or_else(Task::none)
            });
            tasks.push(shared);
            return Task::batch(tasks);
        }
        tasks.push(match owner {
            ScreenKey::Shell if refused => {
                self.shell_call(|shell, ctx| shell.file_refused(kind, ctx))
            }
            ScreenKey::Shell => self.shell_call(|shell, ctx| shell.file_chosen(kind, path, ctx)),
            ScreenKey::Audio => match &mut self.screens.audio {
                AudioSlot::Registered(_) => {
                    let (task, requests) = {
                        let (screens, mut ctx) = self.split(ScreenKey::Audio);
                        let AudioSlot::Registered(screen) = &mut screens.audio;
                        let task = screen.file_chosen(kind, path, &mut ctx);
                        (task, ctx.requests)
                    };
                    return Task::batch([
                        task.map(Message::Audio),
                        self.process_requests(requests),
                    ]);
                }
            },
            ScreenKey::Control => match &mut self.screens.control {
                ControlSlot::Unregistered => Task::none(),
                ControlSlot::Registered(_) => {
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    let task = match &mut screens.control {
                        ControlSlot::Registered(screen) => {
                            let task = screen.file_chosen(kind, path, &mut ctx);
                            screen.settle_sidebars(&mut ctx);
                            task
                        }
                        ControlSlot::Unregistered => Task::none(),
                    };
                    let requests = ctx.requests;
                    Task::batch([task.map(Message::Control), self.process_requests(requests)])
                }
            },
            ScreenKey::Editor => {
                self.editor_call(|editor, ctx| editor.file_chosen(kind, path, ctx))
            }
            ScreenKey::Settings if refused => {
                self.settings_call(|settings, ctx| settings.file_refused(kind, ctx))
            }
            ScreenKey::Settings => {
                self.settings_call(|settings, ctx| settings.file_chosen(kind, path, ctx))
            }
        });
        Task::batch(tasks)
    }

    pub(super) fn quit_screens(&mut self) -> Task<Message> {
        let shell = self.shell_call(Screen::on_quit);
        let audio = match &mut self.screens.audio {
            AudioSlot::Registered(_) => {
                let (task, requests) = {
                    let (screens, mut ctx) = self.split(ScreenKey::Audio);
                    let AudioSlot::Registered(screen) = &mut screens.audio;
                    let task = screen.on_quit(&mut ctx);
                    (task, ctx.requests)
                };
                Task::batch([task.map(Message::Audio), self.process_requests(requests)])
            }
        };
        let control = match &mut self.screens.control {
            ControlSlot::Unregistered => Task::none(),
            ControlSlot::Registered(_) => {
                let (screens, mut ctx) = self.split(ScreenKey::Control);
                let task = match &mut screens.control {
                    ControlSlot::Registered(screen) => screen.on_quit(&mut ctx),
                    ControlSlot::Unregistered => Task::none(),
                };
                let requests = ctx.requests;
                Task::batch([task.map(Message::Control), self.process_requests(requests)])
            }
        };
        let editor = self.editor_call(Screen::on_quit);
        let settings = self.settings_call(Screen::on_quit);
        Task::batch([shell, audio, control, editor, settings])
    }
}

#[cfg(test)]
mod impl_tests;
