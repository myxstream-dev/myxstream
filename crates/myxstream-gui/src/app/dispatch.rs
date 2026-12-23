//! Root update dispatch, links, windows and workspace state.

#[cfg(feature = "instrument")]
use super::capture_activity;
use super::{
    App, Arc, AudioMessage, AudioOutcome, AudioSlot, CONFIRM_DELAY, CollectSemantics,
    ControlMessage, ControlSlot, DeckEvent, DismissReason, Due, EditorHostState, EditorMessage,
    EditorSlot, Layout, Message, PresentationChange, REMEMBER_DEBOUNCE, RESTORE_DELAY, Screen,
    ScreenKey, Severity, Size, SoundId, SoundParams, SystemCue, Task, Workspace, a11y, a11y_view,
    blocking, changes_interface, drop_targets_may_change, is_meter_frame, px, shell, window,
};

impl App {
    // ---- update -----------------------------------------------------

    /// `Program::update`. While assistive technology listens, every message
    /// that can change the interface also asks for the semantic tree for
    /// the accessibility adapter: one collection in flight, at most one per
    /// 50 ms. The collection runs after this update, so it
    /// sees the state the message leaves.
    pub fn update(&mut self, message: Message) -> Task<Message> {
        #[cfg(feature = "instrument")]
        if capture_activity(&message)
            && let Some(instrument) = self.instrument.as_mut()
        {
            instrument.note_activity();
        }
        // Nothing is collected once the orderly quit started.
        let view_may_change = !self.shutting_down() && changes_interface(&message);
        let refresh = if view_may_change {
            let now = self.now();
            self.a11y.wants_refresh(now)
        } else {
            a11y::Refresh::None
        };
        let drop_targets_may_change = drop_targets_may_change(&message);
        let resized = matches!(message, Message::WindowResized(_));
        let task = self.dispatch(message);
        self.sync_inspector_context();
        self.sync_inspector_pane(resized);
        let task = Task::batch([
            task,
            self.sync_frame_interest(),
            self.sync_virtual_surface_poll(),
            self.sync_scope_stream(),
        ]);
        self.capture_drag_presentation();
        let task = if view_may_change && drop_targets_may_change && self.drag.screen().is_some() {
            Task::batch([task, CollectSemantics::task().map(Message::DropTargets)])
        } else {
            task
        };
        // A pointer or programmatic focus move onto an editor control has
        // no tree in hand: read the control's name once, after this update.
        let task = if let Some(id) = self
            .focus
            .focused()
            .filter(|id| crate::screens::control_editor::owns_focus(id))
            && self.footer.claim_focus_label(id)
        {
            Task::batch([task, CollectSemantics::task().map(Message::FocusLabel)])
        } else {
            task
        };
        match refresh {
            a11y::Refresh::None => task,
            refresh => {
                let collect = self.a11y_refresh(refresh);
                Task::batch([task, collect])
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per root message; each delegates to a named method"
    )]
    pub(super) fn dispatch(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowOpened(id) => self.window_opened(id),
            Message::WindowResized(size) => self.window_resized(size),
            Message::ScaleFactor(factor) => {
                self.scale_factor = factor;
                self.control_update(ControlMessage::ModelChanged)
            }
            Message::WindowFocus(focused) => self.window_focus(focused),
            Message::WindowMinimized(minimized) => {
                if let Some(minimized) = minimized {
                    self.window_hidden = minimized;
                }
                Task::none()
            }
            Message::CloseRequested => self.begin_shutdown(),
            Message::PointerPressed => {
                self.focus.pointer_used();
                if self.inspector_state == EditorHostState::LiveConfigurationOpen
                    && let Some(handle) = &self.inspector
                {
                    handle.place();
                }
                Task::none()
            }
            Message::PointerFocused(id) => {
                if id.0 == shell::ids::HEADER_TABS {
                    self.pointer_enter_workspace()
                } else if self.drag.is_dragging() {
                    // The release that ends a drag is a drop, not a click:
                    // focus stays where it was, and the drop moves it if it
                    // places something.
                    Task::none()
                } else {
                    self.focus.pointer_focus(id);
                    Task::none()
                }
            }
            Message::Key(event) => self.key_arrived(event),
            Message::KeyResolved {
                generation,
                text_entry_focused,
            } => self.key_resolved(generation, text_entry_focused, "operation"),
            Message::ActivationResolved { key, tree } => self.activation_resolved(key, &tree),
            Message::FocusTab { backwards, tree } => {
                let change = self.focus.tab_scoped(&tree, &self.overlays, backwards);
                let focus = self.apply_focus_change(change);
                self.footer.note_focus_label(&tree, self.focus.focused());
                let footer =
                    if self.workspace == Workspace::Control && self.overlays.top().is_none() {
                        self.control_update(ControlMessage::FocusChanged)
                    } else {
                        Task::none()
                    };
                Task::batch([focus, footer])
            }
            Message::FocusRestore { plan, tree } => self.focus_restore(plan, &tree),
            Message::DeskFocusRestore { desk, tree } => self.desk_focus_restore(desk, &tree),
            Message::FocusFirst { entry, tree } => {
                let Some(top) = self.overlays.top().filter(|top| top.id == entry) else {
                    return Task::none();
                };
                let change =
                    self.focus
                        .focus_first(&tree, &top.semantics_root, top.initial_focus.as_ref());
                self.apply_focus_change(change)
            }
            Message::FocusReturned { entry, tree } => {
                let Some(top) = self.overlays.top().filter(|top| top.id == entry) else {
                    return Task::none();
                };
                let change = self.focus.focus_returned(
                    &tree,
                    &top.semantics_root,
                    top.initial_focus.as_ref(),
                );
                self.apply_focus_change(change)
            }
            Message::OverlayOutside => self
                .overlays
                .request_dismiss_top(DismissReason::Outside)
                .map_or_else(Task::none, |dismissal| self.dismiss(&dismissal)),
            Message::Due(now) => self.due(now),
            Message::SkinChanged(update) => self.apply_skin(update),
            Message::PlacementRestored => {
                self.placement_tracking = true;
                Task::none()
            }
            Message::ModeRemembered(mode) => mode.map_or_else(Task::none, |mode| {
                self.set_preference(PresentationChange::LastWindowMode(mode))
            }),
            Message::OpenFullResult { accepted, target } => {
                if accepted {
                    let at = self.now() + CONFIRM_DELAY;
                    self.schedule(at, Due::OpenFullConfirm(target))
                } else {
                    self.open_full_fallback(target)
                }
            }
            Message::RestoreWindowResult { accepted, target } => {
                if accepted {
                    Task::none()
                } else {
                    self.restore_window_fallback(target)
                }
            }
            Message::FallbackSize { size, target } => match self.window {
                Some(id) if size.width < px(target.width) => window::maximize(id, true),
                _ => Task::none(),
            },
            Message::PreferenceWritten(result) => {
                if let Err(error) = result {
                    tracing::warn!(%error, "presentation preference not saved");
                }
                Task::none()
            }
            Message::ClipboardImage(has_image) => {
                self.clipboard_has_image = has_image;
                Task::none()
            }
            Message::FileChosen {
                owner,
                entry,
                kind,
                path,
                refused,
            } => {
                self.file_dialogs_open = self.file_dialogs_open.saturating_sub(1);
                self.file_chosen(owner, entry, kind, path, refused)
            }
            Message::AudioLink(event) => {
                let Some(event) = event.take() else {
                    return Task::none();
                };
                // A meter frame only fills
                // the latest-value slot; the desk's presentation clock drains
                // it. Neither the model, the banner nor the desk's view model
                // is rebuilt per frame.
                if is_meter_frame(&event) {
                    let _ = self.audio.apply(event);
                    return self.dispatch(Message::Audio(AudioMessage::MeterFrame));
                }
                #[cfg(feature = "instrument")]
                if let Some(instrument) = self.instrument.as_mut() {
                    instrument.note_activity();
                }
                let task = match self.audio.apply(event) {
                    AudioOutcome::None => Task::none(),
                    AudioOutcome::Synchronised => {
                        self.audio_connection(true);
                        self.audio_error("")
                    }
                    AudioOutcome::Unavailable(text) => {
                        self.audio_connection(false);
                        let task = self.audio_error(&text);
                        self.toasts.audio_connected(false);
                        task
                    }
                };
                // The desk follows the mirror in the same update, so no
                // frame shows a model the desk has not reconciled.
                let desk = self.dispatch(Message::Audio(AudioMessage::Refresh));
                let editor = self.dispatch(Message::Editor(EditorMessage::AudioChanged));
                // An open container stage lists target-backed actions by the
                // Audio Desk's targets.
                let stage = if matches!(
                    &self.screens.control,
                    ControlSlot::Registered(screen) if screen.container_tray_open()
                ) {
                    self.dispatch(Message::Control(ControlMessage::ContainerAudioChanged))
                } else {
                    Task::none()
                };
                Task::batch([task, self.shell_links_changed(), desk, editor, stage])
            }
            Message::DeckLink(event) => {
                let mut deck_notice = None;
                let mut deck_motion = Task::none();
                let mut contained_faces_changed = false;
                if let Some(event) = event.take() {
                    // Live faces are presentation traffic, like audio meter
                    // frames: they may arrive continuously while the model
                    // and event queue are otherwise quiescent.
                    #[cfg(feature = "instrument")]
                    if !matches!(&event, DeckEvent::Frames(_) | DeckEvent::BusyPresses { .. })
                        && let Some(instrument) = self.instrument.as_mut()
                    {
                        instrument.note_activity();
                    }
                    if let DeckEvent::BusyPresses { device, counts } = event {
                        return self
                            .control_call(|screen, ctx| screen.busy_presses(device, counts, ctx));
                    }
                    // The main link's loss ends any inspector
                    // session as `connection-lost`.
                    if matches!(event, DeckEvent::InspectorMustClose(_))
                        && let Some(handle) = &self.inspector
                    {
                        handle.connection_lost();
                    }
                    let notice = matches!(&event, DeckEvent::ReadFailed(..))
                        .then_some(false)
                        .or_else(|| matches!(&event, DeckEvent::Disconnected(_)).then_some(true));
                    let clears_notice = matches!(&event, DeckEvent::Snapshot(_));
                    // Deckd starts with Reduce motion off, so
                    // every connection receives the current setting.
                    let connected = matches!(&event, DeckEvent::Connected(..));
                    // A shown device's faces reply may seed the
                    // busy-press baseline.
                    let shown_frames = matches!(
                        &event,
                        DeckEvent::Frames(frames) if self.deck.shown() == Some(&frames.device_id)
                    );
                    contained_faces_changed = matches!(
                        &event,
                        DeckEvent::Notification(notification)
                            if matches!(
                                notification.as_ref(),
                                myxstream_ipc::dto::deck::DeckdNotification::Deck(
                                    myxstream_ipc::dto::deck::notifications::DeckCoreNotification::ContainedFacesChanged(_)
                                )
                            )
                    ) || matches!(
                        &event,
                        DeckEvent::RealtimeDropped(
                            myxstream_ipc::dto::deck::DeckTopic::DeckAuthoringFaces
                        )
                    );
                    if matches!(&event, DeckEvent::Disconnected(_))
                        && let EditorSlot::Registered(editor) = &mut self.screens.editor
                    {
                        editor.deck_disconnected();
                    }
                    if let DeckEvent::Notification(notification) = &event
                        && let myxstream_ipc::dto::deck::DeckdNotification::Deck(
                            myxstream_ipc::dto::deck::notifications::DeckCoreNotification::ControlSettingsChanged(change),
                        ) = notification.as_ref()
                        && let EditorSlot::Registered(editor) = &mut self.screens.editor
                    {
                        editor.provider_settings_changed(change);
                    }
                    self.deck.apply(event);
                    if connected {
                        deck_motion = self.sync_deck_motion();
                    }
                    if shown_frames
                        && let ControlSlot::Registered(screen) = &mut self.screens.control
                    {
                        screen.busy_presses_reply(&self.deck);
                    }
                    if let Some(persistent) = notice {
                        deck_notice = Some(self.notification(
                            "deck".to_owned(),
                            "Control Deck".to_owned(),
                            self.deck.error().to_owned(),
                            Severity::Error,
                            persistent,
                        ));
                    } else if clears_notice {
                        deck_notice = Some(self.notification(
                            "deck".to_owned(),
                            "Control Deck".to_owned(),
                            String::new(),
                            Severity::Info,
                            false,
                        ));
                    }
                }
                // Settings follows its own inspected device.
                let settings = if self.settings_sheet_open() || self.control_route_open() {
                    self.settings_call(crate::screens::settings::Settings::deck_changed)
                } else {
                    Task::none()
                };
                // Keep the root's ordinary editor-first reconciliation.
                // A local removal starts its retained close in the mutation
                // reply; only that captured editor skips later deck refreshes.
                let retain_editor = matches!(
                    &self.screens.control,
                    ControlSlot::Registered(screen)
                        if screen.editor_closing()
                            && screen.retains_container_removal_editor()
                );
                let editor = if retain_editor {
                    Task::none()
                } else {
                    self.dispatch(Message::Editor(EditorMessage::ModelChanged))
                };
                let control = self.control_update(ControlMessage::ModelChanged);
                let contained_faces = if contained_faces_changed {
                    self.dispatch(Message::Control(ControlMessage::ContainerFacesChanged))
                } else {
                    Task::none()
                };
                Task::batch([
                    deck_notice.unwrap_or_else(Task::none),
                    deck_motion,
                    self.shell_links_changed(),
                    control,
                    contained_faces,
                    editor,
                    settings,
                ])
            }
            Message::VirtualSurfaceObserved(device, started, status) => {
                self.virtual_surface_observed(&device, started, &status)
            }
            Message::AudioError(text) => self.audio_error(&text),
            Message::ScopeSynced(generation, result) => {
                if let Err(error) = &result {
                    tracing::warn!(%error, "the Scope stream was not updated");
                }
                let now = self.now();
                self.scope_stream.finished(generation, result.is_ok(), now);
                Task::none()
            }
            Message::Notification {
                source,
                title,
                text,
                severity,
                persistent,
            } => self.notification(source, title, text, severity, persistent),
            Message::ToastCueFinished => Task::none(),
            Message::DeckMotionSynced => Task::none(),
            Message::AudioConnection(connected) => {
                self.audio_connection(connected);
                self.shell_links_changed()
            }
            Message::Signal(signal) => {
                tracing::info!(?signal, "quit signal received");
                self.begin_shutdown()
            }
            Message::ShutdownRemembered(mode) => self.shutdown_remembered(mode),
            Message::ShutdownPersisted => self.finish_shutdown(),
            Message::A11y(event) => self.a11y_event(event),
            Message::A11yTree(tree) => {
                let now = self.now();
                let view = a11y_view(&self.focus, &self.overlays, self.scale_factor);
                let refresh = self.a11y.tree_collected(tree, &view, now);
                self.a11y_refresh(refresh)
            }
            Message::DropTargets(tree) => {
                self.drag.collect_targets(&tree);
                if let Some(pointer) = self.drag.ghost() {
                    self.drag.move_collected(pointer);
                    if self.workspace == Workspace::Control {
                        return self.control_update(ControlMessage::ModifiersChanged);
                    }
                }
                Task::none()
            }
            Message::FocusLabel(tree) => {
                self.footer.note_focus_label(&tree, self.focus.focused());
                if self.workspace == Workspace::Control && self.overlays.top().is_none() {
                    self.control_update(ControlMessage::FocusChanged)
                } else {
                    Task::none()
                }
            }
            Message::Announce(text) => {
                self.announce(&text);
                Task::none()
            }
            Message::Inspector(event) => self.inspector_event(event),
            Message::Shell(message) => {
                self.shell_call(|shell, ctx| Screen::update(shell, message, ctx))
            }
            Message::Audio(message) => {
                let (task, requests) = {
                    let (screens, mut ctx) = self.split(ScreenKey::Audio);
                    let AudioSlot::Registered(screen) = &mut screens.audio;
                    let task = screen.update(message, &mut ctx);
                    (task, ctx.requests)
                };
                Task::batch([task.map(Message::Audio), self.process_requests(requests)])
            }
            Message::Control(message) => self.control_update(message),
            Message::Editor(message) => self.editor_call(|screen, ctx| screen.update(message, ctx)),
            Message::Settings(message) => {
                self.settings_call(|settings, ctx| Screen::update(settings, message, ctx))
            }
            #[cfg(feature = "instrument")]
            Message::Instrument(event) => self.instrument(event),
            #[cfg(any(test, feature = "test-support"))]
            Message::ProbeInspector(request) => self.inspector_request(request),
            #[cfg(any(test, feature = "test-support"))]
            Message::Probe(input) => {
                self.probe_inputs.push(input);
                Task::none()
            }
        }
    }

    /// Applies a changed audio error text to the toasts and their cue.
    pub(super) fn audio_error(&mut self, text: &str) -> Task<Message> {
        self.audio.set_error(text);
        let now = self.now();
        let generation = self.toasts.generation();
        let newly_appeared_error = !text.is_empty() && !self.toasts.contains_source("audio");
        let expiry = if let Some(deadline) = self.toasts.audio_error_changed(text, now) {
            self.schedule(deadline, Due::ToastExpire)
        } else {
            self.cancel(Due::ToastExpire);
            Task::none()
        };
        Task::batch([expiry, self.toast_cue(generation, newly_appeared_error)])
    }

    /// Records the audio connection state and passes it to the toasts.
    fn audio_connection(&mut self, connected: bool) {
        self.audio_connected = connected;
        self.toasts.audio_connected(connected);
    }

    pub(super) fn notification(
        &mut self,
        source: String,
        title: String,
        text: String,
        severity: Severity,
        persistent: bool,
    ) -> Task<Message> {
        let now = self.now();
        let generation = self.toasts.generation();
        let newly_appeared_error =
            severity == Severity::Error && !self.toasts.source_is_error(&source);
        let expiry = if let Some(deadline) = self
            .toasts
            .notify(source, title, text, severity, persistent, now)
        {
            self.schedule(deadline, Due::ToastExpire)
        } else {
            self.cancel(Due::ToastExpire);
            Task::none()
        };
        Task::batch([expiry, self.toast_cue(generation, newly_appeared_error)])
    }

    fn toast_cue(&self, previous_generation: u64, newly_appeared_error: bool) -> Task<Message> {
        if !newly_appeared_error || self.toasts.generation() == previous_generation {
            return Task::none();
        }
        let Some(handle) = self.deck.handle().cloned() else {
            return Task::none();
        };
        let Ok(sound) = SoundId::new("pop") else {
            return Task::none();
        };
        Task::perform(handle.call::<SystemCue>(SoundParams { sound }), |_| {
            Message::ToastCueFinished
        })
    }

    fn window_opened(&mut self, id: window::Id) -> Task<Message> {
        if self.window.is_some() {
            return Task::none();
        }
        self.window = Some(id);
        // `window_adapter.start`: restore the mode 250 ms after the map.
        let at = self.now() + RESTORE_DELAY;
        Task::batch([
            window::scale_factor(id).map(Message::ScaleFactor),
            self.schedule(at, Due::PlacementRestore),
        ])
    }

    /// While the shell is compact or recovery the
    /// Control Desk is not shown, so its overlays and its editor's are
    /// neither drawn nor block, and take no input; they stay open, and
    /// widening shows them again as they were.
    fn suspend_hidden_overlays(&mut self) {
        let hidden: &[ScreenKey] = if self.layout.audio_small() {
            &[ScreenKey::Control, ScreenKey::Editor]
        } else {
            &[]
        };
        self.overlays.suspend_owners(hidden);
    }

    pub(super) fn window_resized(&mut self, size: Size) -> Task<Message> {
        self.window_size = size;
        // A minimised window reports a zero size on some platforms.
        self.window_hidden = size.width <= 0.0 || size.height <= 0.0;
        let previous = self.layout;
        let previous_top = self.overlays.top_id().cloned(); // clone: compared after the suspension changes.
        self.layout = Layout::for_size(size);
        self.suspend_hidden_overlays();
        let mut tasks = Vec::new();
        if previous.audio_small()
            && !self.layout.audio_small()
            && let Some(top) = self.overlays.top()
            && previous_top.as_ref() != Some(&top.id)
        {
            let entry = top.id.clone(); // clone: the message names the returned entry.
            tasks.push(
                CollectSemantics::task().map(move |tree| Message::FocusReturned {
                    entry: entry.clone(), // clone: per yielded tree.
                    tree,
                }),
            );
        }
        if let Some(cancelled) = self.drag.window_resized() {
            tasks.push(self.drag_cancelled(cancelled));
        }
        if previous != self.layout
            && self.layout.audio_small()
            && self.workspace == Workspace::Control
            && let Some(cancelled) = self.drag.hidden()
        {
            tasks.push(self.drag_cancelled(cancelled));
        }
        if self.placement_tracking {
            let at = self.now() + REMEMBER_DEBOUNCE;
            tasks.push(self.schedule(at, Due::PlacementRemember));
        }
        if previous != self.layout {
            tasks.push(self.shell_call(|shell, ctx| shell.layout_changed(previous, ctx)));
        }
        if self.layout.full_desk() {
            tasks.push(self.dispatch(Message::Editor(EditorMessage::Rehost)));
            tasks.push(self.control_update(ControlMessage::WindowResized));
        }
        Task::batch(tasks)
    }

    fn window_focus(&mut self, focused: bool) -> Task<Message> {
        self.a11y.window_focus(focused);
        self.skin = self.skin.with_window_focus(focused);
        if focused {
            // Focus comes back only to a visible window.
            self.window_hidden = false;
            return self.refresh_clipboard();
        }
        // iced has no minimise or occlusion event: ask on focus loss.
        let minimized = self.window.map_or_else(Task::none, |id| {
            window::is_minimized(id).map(Message::WindowMinimized)
        });
        let drag = self
            .drag
            .focus_lost()
            .map_or_else(Task::none, |cancelled| self.drag_cancelled(cancelled));
        Task::batch([minimized, drag])
    }

    /// Re-reads whether the clipboard holds an image (focus-in, or the icon
    /// menu opened).
    pub(super) fn refresh_clipboard(&self) -> Task<Message> {
        let clipboard = Arc::clone(&self.platform.clipboard); // clone: the blocking read owns a handle.
        Task::perform(
            blocking(move || crate::platform::clipboard::has_image(clipboard.as_ref())),
            |has_image| Message::ClipboardImage(has_image.unwrap_or(false)),
        )
    }

    pub(super) fn select_workspace(&mut self, workspace: Workspace) -> Task<Message> {
        if workspace == self.workspace {
            return Task::none();
        }
        let leaving = self.workspace;
        self.workspace = workspace;
        let focus = self.switch_desk_focus(leaving, workspace);
        let control_leave = if leaving == Workspace::Control {
            Task::batch([
                self.leave_control_editor(),
                self.control_update(ControlMessage::WorkspaceLeft),
            ])
        } else {
            Task::none()
        };
        let chooser_entry = if workspace == Workspace::Control {
            self.control_update(ControlMessage::SetupEntered)
        } else {
            Task::none()
        };
        if leaving == Workspace::Control
            && let Some(cancelled) = self.drag.hidden()
        {
            return Task::batch([
                focus,
                control_leave,
                chooser_entry,
                self.drag_cancelled(cancelled),
            ]);
        }
        Task::batch([focus, control_leave, chooser_entry])
    }

    /// Keeps the daemon's selected frame device aligned with the one kind
    /// of active screen that paints deck faces. Authoring remains selected
    /// while Audio, Settings or a minimised window clears frame interest.
    fn sync_frame_interest(&mut self) -> Task<Message> {
        let visible = self.workspace == Workspace::Control
            && !self.window_hidden
            && !self.settings_sheet_open();
        let device = visible.then(|| self.deck.shown().cloned()).flatten();
        self.deck.select_frames(device);
        Task::none()
    }
}
