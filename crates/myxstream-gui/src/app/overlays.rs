//! Overlay focus, virtual surfaces, placement and shutdown.

use super::InspectorContext;
use super::{
    App, Arc, AudioMessage, AudioSlot, BTreeSet, Clock, Closed, CollectSemantics, ControlMessage,
    ControlSlot, ControlTimer, Deadline, DeviceId, Dismissal, Due, EditorHostState, EditorMessage,
    EditorSlot, FocusChange, FullSize, Instant, Lifecycle, Message, OPEN_FULL_REQUEST,
    PresentationChange, ReducedMotionParams, SHUTDOWN_WAIT, SetReducedMotion, SettingsSlot,
    Severity, Size, SkinUpdate, SurfaceStatus, Task, VIRTUAL_SURFACE_POLL, WIDE_MINIMUM,
    WindowMode, Workspace, blocking, collect_for_a11y, focus_reveal_task, focusable, inspector,
    prefs, px, scope_stream, scratch, virtual_deck, window,
};

impl App {
    // ---- overlays and focus -------------------------------------------

    /// The host closes the top entry for a permitted dismissal and tells
    /// its owner (`requestDismissTop` → `requestHostDismiss`).
    pub(super) fn dismiss(&mut self, dismissal: &Dismissal) -> Task<Message> {
        let focus_revision = self.focus.revision();
        let closed = self.overlays.close(&dismissal.entry, true);
        let restore = self.after_close(closed, focus_revision);
        let owner = self.screen_dismissed(dismissal);
        Task::batch([restore, owner])
    }

    /// The next turn after an entry closed: its opener's focus, or the new
    /// top dialogue's first focus.
    pub(super) fn after_close(
        &mut self,
        closed: Option<Closed>,
        focus_revision: u64,
    ) -> Task<Message> {
        let Some(closed) = closed else {
            return Task::none();
        };
        let returned_from_settings = closed.was_top
            && closed.entry.id.as_str() == crate::screens::settings::SETTINGS_ENTRY
            && !self.overlays.background_blocked()
            && self.workspace == Workspace::Control;
        if closed.restore.is_none() && !self.overlays.background_blocked() {
            self.overlay_desk = None;
        }
        let restore = if let Some(mut plan) = closed.restore {
            plan.focus_revision = focus_revision;
            CollectSemantics::task().map(move |tree| Message::FocusRestore {
                // clone: the plan is applied to each tree the task yields (once).
                plan: plan.clone(),
                tree,
            })
        } else {
            match self.overlays.top() {
                Some(top) if closed.was_top && top.kind.traps_focus() => {
                    // clone: the message names the entry that should take focus.
                    let entry = top.id.clone();
                    CollectSemantics::task().map(move |tree| Message::FocusFirst {
                        // clone: as above, per yielded tree.
                        entry: entry.clone(),
                        tree,
                    })
                }
                _ => Task::none(),
            }
        };
        let chooser_entry = if returned_from_settings {
            self.control_update(ControlMessage::SetupEntered)
        } else {
            Task::none()
        };
        Task::batch([restore, chooser_entry])
    }

    pub(super) fn apply_focus_change(&mut self, change: Option<FocusChange>) -> Task<Message> {
        let Some(change) = change else {
            return Task::none();
        };
        // clone: the semantic follow-up owns the id after the focus task.
        let target = change.id.clone();
        let was_text = std::mem::replace(&mut self.text_input_focused, change.text_input);
        let focus = if change.text_input {
            iced::widget::operation::focus(iced::widget::Id::from(change.id.0))
        } else if was_text {
            iced::advanced::widget::operate(focusable::unfocus())
        } else {
            Task::none()
        };
        let reveal = focus_reveal_task(target);
        Task::batch([focus, reveal])
    }

    // ---- on-screen deck status ----------------------------------------

    /// The virtual decks whose on-screen status is shown now: the
    /// Control Desk's shown virtual deck while the Control workspace is up
    /// (its toolbar's Show on screen / Hide), and the selected virtual deck
    /// of each open Settings Devices form.
    fn watched_virtual_surfaces(&self) -> BTreeSet<DeviceId> {
        let mut watched = BTreeSet::new();
        if self.shutting_down() {
            return watched;
        }
        if self.workspace == Workspace::Control
            && let Some(device) =
                crate::screens::control_desk::ControlDesk::watched_virtual_surface(&self.deck)
        {
            watched.insert(device);
        }
        if let SettingsSlot::Registered(settings) = &self.screens.settings {
            watched.extend(settings.watched_virtual_surfaces(&self.overlays, self.deck.model()));
        }
        watched
    }

    /// Brings the audio connection's `scope`
    /// subscription and selection to what the shown desk wants.
    pub(super) fn sync_scope_stream(&mut self) -> Task<Message> {
        let now = self.now();
        let Some(handle) = self.audio.handle().filter(|handle| handle.is_open()) else {
            let _ = self.scope_stream.sync(None, None, now);
            return Task::none();
        };
        let generation = handle.generation();
        // The routes are known once this connection's snapshot is applied.
        let synchronised = Some(generation) == self.audio.model().generation;
        let wanted = scope_stream::wanted(
            self.workspace == Workspace::Audio && synchronised && !self.window_hidden,
            *self.prefs.settings(),
            self.audio.model(),
        );
        let Some(change) = self.scope_stream.sync(Some(generation), wanted, now) else {
            return Task::none();
        };
        // clone: the call's future owns its connection handle.
        let handle = handle.clone();
        let sources = change.sources();
        self.audio.scope_mut().select(sources);
        let AudioSlot::Registered(desk) = &mut self.screens.audio;
        desk.select_scope(sources);
        Task::perform(scope_stream::apply(handle, change), move |result| {
            Message::ScopeSynced(generation, result)
        })
    }

    pub(super) fn sync_virtual_surface_poll(&mut self) -> Task<Message> {
        let scheduled = self
            .deadlines
            .iter()
            .any(|deadline| deadline.due == Due::VirtualSurfacePoll);
        if self.watched_virtual_surfaces().is_empty() {
            if scheduled {
                self.cancel(Due::VirtualSurfacePoll);
            }
            return Task::none();
        }
        if scheduled {
            return Task::none();
        }
        let at = self.now() + VIRTUAL_SURFACE_POLL;
        self.schedule(at, Due::VirtualSurfacePoll)
    }

    /// The poll is due: each watched surface is observed once, on the
    /// blocking pool, unless its previous observation is
    /// still unanswered. Each answer carries the instant it started, so a
    /// watcher can drop one older than its own latest query or action.
    fn poll_virtual_surfaces(&mut self) -> Task<Message> {
        let started = self.now();
        let due: Vec<DeviceId> = self
            .watched_virtual_surfaces()
            .into_iter()
            .filter(|device| !self.virtual_surface_polls.contains(device))
            .collect();
        // clone: the in-flight set and the worker each own the id.
        self.virtual_surface_polls.extend(due.iter().cloned());
        Task::batch(due.into_iter().map(|device| {
            let service = Arc::clone(&self.platform.virtual_deck); // clone: the blocking status worker owns the seam.
            Task::perform(
                async move {
                    // clone: the worker consumes one identity while the answer keeps another.
                    let status = virtual_deck::observe(service, device.clone()).await;
                    (device, status)
                },
                move |(device, status)| Message::VirtualSurfaceObserved(device, started, status),
            )
        }))
    }

    /// Both watchers take the answer; each keeps it only for its own deck.
    pub(super) fn virtual_surface_observed(
        &mut self,
        device: &DeviceId,
        started: Instant,
        status: &SurfaceStatus,
    ) -> Task<Message> {
        self.virtual_surface_polls.remove(device);
        let control = self.control_update(ControlMessage::VirtualSurfacePolled(
            device.clone(), // clone: the desk and Settings each take the answer.
            started,
            status.clone(), // clone: the desk and Settings each take the answer.
        ));
        if let SettingsSlot::Registered(settings) = &mut self.screens.settings {
            settings.virtual_surface_observed(device, started, status);
        }
        control
    }

    // ---- timers -------------------------------------------------------

    pub(super) fn schedule(&mut self, at: Instant, due: Due) -> Task<Message> {
        self.cancel(due);
        let (task, wake) = match self.clock {
            Clock::Manual(_) => (Task::none(), None),
            Clock::System => {
                let (task, wake) = Task::perform(
                    tokio::time::sleep_until(tokio::time::Instant::from_std(at)),
                    |()| Message::Due(Instant::now()),
                )
                .abortable();
                (task, Some(wake))
            }
        };
        self.deadlines.push(Deadline { at, due, wake });
        task
    }

    pub(super) fn cancel(&mut self, due: Due) {
        self.deadlines
            .retain(|deadline| !deadline.due.same_kind(due));
    }

    pub(super) fn due(&mut self, now: Instant) -> Task<Message> {
        if let Clock::Manual(clock) = &mut self.clock
            && now > *clock
        {
            *clock = now;
        }
        let (fired, pending): (Vec<_>, Vec<_>) = self
            .deadlines
            .drain(..)
            .partition(|deadline| deadline.at <= now);
        self.deadlines = pending;
        let mut tasks = Vec::new();
        for deadline in fired {
            let due = deadline.due;
            drop(deadline);
            tasks.push(match due {
                Due::PlacementRestore => self.placement_restore(),
                Due::PlacementRemember => self.placement_remember(),
                Due::OpenFullConfirm(target) => {
                    if self.window_size.width < px(target.width) {
                        self.open_full_fallback(target)
                    } else {
                        Task::none()
                    }
                }
                Due::ToastExpire => {
                    let _hidden = self.toasts.expire(now);
                    if let Some(deadline) = self.toasts.next_deadline() {
                        self.schedule(deadline, Due::ToastExpire)
                    } else {
                        Task::none()
                    }
                }
                Due::EditorCommit(generation) => {
                    self.dispatch(Message::Editor(EditorMessage::CommitDue(generation)))
                }
                Due::EditorPreview(generation) => {
                    self.dispatch(Message::Editor(EditorMessage::PreviewDue(generation)))
                }
                Due::A11yCollect => {
                    if self.a11y.collect_due(now) {
                        collect_for_a11y()
                    } else {
                        Task::none()
                    }
                }
                Due::KeyFocusTimeout(generation) => {
                    tracing::debug!(
                        target: "myxstream_gui::keys",
                        generation,
                        queue_len = self.pending_keys.len(),
                        "key focus check timed out; treating text entry as unfocused"
                    );
                    self.key_resolved(generation, false, "timeout")
                }
                Due::Control(ControlTimer::FaceReady) => {
                    self.control_update(ControlMessage::Tick(now))
                }
                Due::Control(timer) => self.control_update(ControlMessage::Timer(timer)),
                Due::AudioTick => self.dispatch(Message::Audio(AudioMessage::Tick)),
                Due::InspectorDeadline(attempt) => {
                    if let Some(handle) = &self.inspector {
                        handle.deadline(attempt);
                    }
                    Task::none()
                }
                Due::Screen(screen, due) => self.screen_due(screen, due),
                Due::VirtualSurfacePoll => self.poll_virtual_surfaces(),
            });
        }
        Task::batch(tasks)
    }

    // ---- placement ----------------------------------------------------

    /// Restores the remembered window mode, if any, with the window forced
    /// opaque meanwhile.
    fn placement_restore(&mut self) -> Task<Message> {
        let mode = self.prefs.settings().last_window_mode;
        let placement = Arc::clone(&self.platform.placement); // clone: the blocking call owns a handle.
        Task::perform(
            blocking(move || {
                let _opaque = placement.force_opaque();
                mode.is_none_or(|mode| placement.restore_mode(mode))
            }),
            |_| Message::PlacementRestored,
        )
    }

    /// Reads the window's current mode so that it can be remembered.
    fn placement_remember(&self) -> Task<Message> {
        let placement = Arc::clone(&self.platform.placement); // clone: the blocking call owns a handle.
        Task::perform(blocking(move || placement.remember_mode()), |mode| {
            Message::ModeRemembered(mode.flatten())
        })
    }

    /// `openFullWindow` → `openFull(1400, 900)`.
    pub(super) fn open_full(&mut self) -> Task<Message> {
        let target = FullSize::clamped(OPEN_FULL_REQUEST.width, OPEN_FULL_REQUEST.height);
        let placement = Arc::clone(&self.platform.placement); // clone: the blocking call owns a handle.
        Task::perform(
            blocking(move || placement.open_full(target)),
            move |accepted| Message::OpenFullResult {
                accepted: accepted.unwrap_or(false),
                target,
            },
        )
    }

    /// Un-maximizes, resizes to at least the target, and maximizes if still
    /// too narrow.
    pub(super) fn open_full_fallback(&self, target: FullSize) -> Task<Message> {
        let Some(id) = self.window else {
            return Task::none();
        };
        let size = Size::new(
            self.window_size.width.max(px(target.width)),
            self.window_size.height.max(px(target.height)),
        );
        window::maximize::<Message>(id, false)
            .chain(window::resize(id, size))
            .chain(window::size(id).map(move |size| Message::FallbackSize { size, target }))
    }

    /// Recovery action: use the desktop seam when available; other skins
    /// receive only the minimum-size toolkit request.
    pub(super) fn restore_window(&self) -> Task<Message> {
        let target = WIDE_MINIMUM;
        // clone: the blocking task needs shared placement ownership beyond this borrow.
        let placement = Arc::clone(&self.platform.placement);
        Task::perform(
            blocking(move || placement.restore_window(target)),
            move |accepted| Message::RestoreWindowResult {
                accepted: accepted.unwrap_or(false),
                target,
            },
        )
    }

    pub(super) fn restore_window_fallback(&self, target: FullSize) -> Task<Message> {
        self.window.map_or_else(Task::none, |id| {
            window::resize(id, Size::new(px(target.width), px(target.height)))
        })
    }

    // ---- preferences ----------------------------------------------------

    pub(super) fn set_preference(&mut self, change: PresentationChange) -> Task<Message> {
        let motion_changed = matches!(change, PresentationChange::ReducedMotion(_));
        let write = self.prefs.apply(change);
        self.skin = self
            .skin
            .with_reduced_motion(self.prefs.settings().reduced_motion);
        let motion = self.control_update(ControlMessage::MotionChanged);
        let Some(roots) = self.roots.as_ref().filter(|_| write) else {
            return Task::batch([
                motion,
                if motion_changed {
                    self.sync_deck_motion()
                } else {
                    Task::none()
                },
            ]);
        };
        let roots = Arc::clone(roots); // clone: the blocking write owns a handle.
        let write = Task::perform(
            blocking(move || {
                prefs::write(&roots, change)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }),
            |result| {
                Message::PreferenceWritten(
                    result.unwrap_or_else(|| Err("preference writer stopped".to_owned())),
                )
            },
        );
        Task::batch([
            motion,
            write,
            if motion_changed {
                self.sync_deck_motion()
            } else {
                Task::none()
            },
        ])
    }

    /// Sends the current Reduce motion setting to deckd, on
    /// every deck connection and on every change of the setting.
    pub(super) fn sync_deck_motion(&self) -> Task<Message> {
        let Some(handle) = self.deck.handle().cloned() else {
            return Task::none();
        };
        let reduced = self.prefs.settings().reduced_motion;
        Task::perform(
            handle.call::<SetReducedMotion>(ReducedMotionParams { reduced }),
            |_| Message::DeckMotionSynced,
        )
    }

    // ---- skin and hand-off ----------------------------------------------

    pub(super) fn apply_skin(&mut self, update: SkinUpdate) -> Task<Message> {
        // The same style functions and motion preference over the new tokens.
        let previous_skin = self.skin.clone(); // clone: a following plate may retain the prior palette for one frame table.
        let deck_changed = update
            .deck
            .as_ref()
            .is_some_and(|deck| deck.as_ref() != self.deck_art.as_ref());
        let expected_theme = update
            .deck
            .as_deref()
            .map(myxstream_artwork::DeckTheme::digest);
        let key_palette = update
            .deck
            .as_deref()
            .map_or(self.deck_art.keys, |deck| deck.keys);
        self.skin = self
            .skin
            .with_tokens(update.tokens)
            .with_device_key_palette(key_palette);
        let AudioSlot::Registered(audio) = &mut self.screens.audio;
        audio.refresh_inspector_skin(&self.skin);
        let inspector_tokens_changed =
            inspector::tokens(&previous_skin) != inspector::tokens(&self.skin);
        let carousel = if let (true, Some(expected)) = (deck_changed, expected_theme) {
            self.control_update(ControlMessage::ThemeFrameChanged {
                previous_skin: Arc::new(previous_skin),
                expected,
            })
        } else {
            self.control_update(ControlMessage::ModelChanged)
        };
        if let Some(logo) = update.logo {
            self.logo = logo;
        }
        // The helper's chrome and page follow the skin.
        if inspector_tokens_changed
            && self.inspector_state != EditorHostState::Closed
            && let Some(handle) = &self.inspector
        {
            handle.restyle(inspector::tokens(&self.skin));
        }
        match update.deck {
            Some(deck) if deck != self.deck_art => {
                self.deck_art = deck;
                // The Settings poster previews follow the new deck theme.
                Task::batch([
                    carousel,
                    self.settings_call(crate::screens::settings::Settings::deck_art_changed),
                    self.dispatch(Message::Editor(EditorMessage::ThemeChanged)),
                ])
            }
            _ => carousel,
        }
    }

    // ---- Property Inspector ---------------------------------------------

    fn inspector_state_changed(
        &mut self,
        state: inspector::EditorHostState,
        refusal: Option<String>,
    ) -> Task<Message> {
        self.inspector_state = state;
        self.inspector_refusal = refusal;
        if !state.host_exists() {
            self.cancel(Due::InspectorDeadline(0));
        }
        let unavailable = state == inspector::EditorHostState::Unavailable;
        let (detail, severity) = if unavailable {
            (
                self.inspector_refusal
                    .as_deref()
                    .unwrap_or(inspector::HOST_UNAVAILABLE)
                    .to_owned(),
                Severity::Error,
            )
        } else {
            (String::new(), Severity::Info)
        };
        self.notification(
            "property-inspector".to_owned(),
            "Property Inspector".to_owned(),
            detail,
            severity,
            unavailable,
        )
    }

    pub(super) fn inspector_event(&mut self, event: inspector::Event) -> Task<Message> {
        match event {
            inspector::Event::Started(handle) => {
                self.inspector = Some(handle);
                Task::none()
            }
            inspector::Event::State(state) => self.inspector_state_changed(state, None),
            inspector::Event::Refused(reason) => {
                self.inspector_state_changed(inspector::EditorHostState::Unavailable, Some(reason))
            }
            inspector::Event::HostCreated(attempt) => {
                let at = self.now() + inspector::REGISTRATION_DEADLINE;
                self.schedule(at, Due::InspectorDeadline(attempt))
            }
            inspector::Event::Registered(_) => {
                self.cancel(Due::InspectorDeadline(0));
                Task::none()
            }
            inspector::Event::Closed { opener } => {
                // 01a host contract: focus returns to "Configure action…",
                // on the Control Desk only. Elsewhere, or under a blocking
                // overlay, the Control Desk remembers it for when it is
                // shown again.
                if self.inspector_context() == InspectorContext::Editor {
                    // clone: the model and the operation each take the id.
                    self.focus.focus(opener.clone());
                    self.apply_focus_change(Some(FocusChange {
                        id: opener,
                        text_input: false,
                    }))
                } else {
                    self.desk_focus
                        .set(Workspace::Control, Some((opener, false)));
                    Task::none()
                }
            }
        }
    }

    /// Share the editor's logical geometry with the companion.
    pub(super) fn sync_inspector_pane(&self, resized: bool) {
        let Some(handle) = &self.inspector else {
            return;
        };
        if matches!(&self.screens.editor, EditorSlot::Unregistered) {
            return;
        }
        let (pane, using_slide_target) = self.inspector_pane();
        handle.editor_pane(pane, using_slide_target && !resized);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "round to logical compositor pixels"
    )]
    fn inspector_pane(&self) -> (Option<iced::Rectangle<i32>>, bool) {
        let editor_open = self.workspace == Workspace::Control
            && !self.layout.audio_small()
            && matches!(&self.screens.editor, EditorSlot::Registered(editor) if editor.selection().is_some());
        if !editor_open {
            return (None, false);
        }
        let using_slide_target = match &self.screens.control {
            ControlSlot::Registered(screen) => {
                if screen.editor_closing() {
                    return (None, false);
                }
                screen.editor_is_sliding()
            }
            ControlSlot::Unregistered => false,
        };
        let width = self.window_size.width;
        let editor_width = crate::screens::control_editor::side_editor_width(width);
        let inset = self.control_editor_inset(width, using_slide_target);
        let area =
            crate::screens::control_desk::geometry::workbench_area(self.window_size, self.layout);
        let pane = iced::Rectangle {
            x: (super::view::editor_slide_x(width, inset) + crate::screens::shell::FRAME_INSET)
                .round() as i32,
            y: area.y.round() as i32,
            width: editor_width.round() as i32,
            height: area.height.round() as i32,
        };
        (Some(pane), using_slide_target)
    }

    fn inspector_context(&self) -> InspectorContext {
        if self.workspace != Workspace::Control {
            InspectorContext::OtherDesk
        } else if self.overlays.background_blocked() || self.file_dialogs_open > 0 {
            InspectorContext::Overlay
        } else if matches!(
            &self.screens.control,
            ControlSlot::Registered(screen)
                if screen.action_tab() != crate::vm::control::ActionTab::Closed
        ) {
            InspectorContext::ActionsPanel
        } else {
            InspectorContext::Editor
        }
    }

    /// App overlays, native choosers and the actions panel share
    /// the companion's close rule with switching to the Audio Desk.
    pub(super) fn sync_inspector_context(&mut self) {
        let context = self.inspector_context();
        let previous = std::mem::replace(&mut self.inspector_context, context);
        if context != previous
            && context != InspectorContext::Editor
            && let Some(handle) = &self.inspector
        {
            handle.close();
        }
    }

    /// A screen's live-configuration request (`RootCtx::live_configuration`).
    pub(super) fn inspector_request(&mut self, request: inspector::Request) -> Task<Message> {
        if matches!(
            request,
            inspector::Request::Open(_) | inspector::Request::Retry | inspector::Request::Present
        ) && matches!(
            self.inspector_context(),
            InspectorContext::Overlay | InspectorContext::OtherDesk
        ) {
            return Task::none();
        }
        #[cfg(any(test, feature = "test-support"))]
        // clone: test evidence retains the request while the actor receives the original.
        self.inspector_requests.push(request.clone());
        let Some(handle) = &self.inspector else {
            tracing::debug!("the Property Inspector actor is not running; request dropped");
            return Task::none();
        };
        match request {
            inspector::Request::Open(target) => {
                let Some(logical_size) = inspector::logical_size() else {
                    return Task::none();
                };
                self.sync_inspector_pane(false);
                handle.open(inspector::OpenRequest {
                    target,
                    logical_size,
                    tokens: inspector::tokens(&self.skin),
                });
            }
            inspector::Request::Retarget(target) => handle.retarget(target),
            inspector::Request::Close => handle.close(),
            inspector::Request::Retry => handle.retry(),
            inspector::Request::Present => handle.present(),
        }
        Task::none()
    }

    // ---- shutdown -------------------------------------------------------

    /// The first SIGTERM/SIGINT or window close starts the orderly quit;
    /// later ones are ignored.
    pub(super) fn begin_shutdown(&mut self) -> Task<Message> {
        if self.shutting_down() {
            return Task::none();
        }
        self.lifecycle = Lifecycle::ShuttingDown;
        tracing::info!("myXstream GUI stopping");
        self.a11y.shut_down();
        // The inspector's `closed` is the close path's last RPC.
        if let Some(handle) = &self.inspector {
            handle.quit();
        }
        let screens = self.quit_screens();
        let placement = Arc::clone(&self.platform.placement); // clone: the blocking call owns a handle.
        let remember = Task::perform(blocking(move || placement.remember_mode()), |mode| {
            Message::ShutdownRemembered(mode.flatten())
        });
        Task::batch([screens, remember])
    }

    pub(super) fn shutdown_remembered(&mut self, mode: Option<WindowMode>) -> Task<Message> {
        let Some(mode) = mode else {
            return self.finish_shutdown();
        };
        let change = PresentationChange::LastWindowMode(mode);
        let write = self.prefs.apply(change);
        match self.roots.as_ref().filter(|_| write) {
            Some(roots) => {
                let roots = Arc::clone(roots); // clone: the blocking write owns a handle.
                Task::perform(
                    blocking(move || {
                        if let Err(error) = prefs::write(&roots, change) {
                            tracing::warn!(%error, "window mode not saved at quit");
                        }
                    }),
                    |_| Message::ShutdownPersisted,
                )
            }
            None => self.finish_shutdown(),
        }
    }

    /// Close the links and wait for their workers to stop, at most
    /// [`SHUTDOWN_WAIT`] in all (the inspector
    /// close is inside the same bound), remove this process's scratch
    /// directory and quit with status 0.
    pub(super) fn finish_shutdown(&mut self) -> Task<Message> {
        self.links.close();
        let closed = self.links.closed();
        let inspector = self.inspector.as_ref().map(inspector::Handle::stopped);
        let roots = self.roots.as_ref().map(Arc::clone); // clone: the removal owns a handle.
        Task::future(async move {
            let all_closed = async move {
                match inspector {
                    Some(inspector) => {
                        futures::join!(closed, inspector);
                    }
                    None => closed.await,
                }
            };
            if tokio::time::timeout(SHUTDOWN_WAIT, all_closed)
                .await
                .is_err()
            {
                tracing::warn!(
                    "the daemon links or inspector did not stop within 2 s; quitting anyway"
                );
            }
            if let Some(roots) = roots
                && let Err(error) = scratch::remove_dir(&roots, std::process::id()).await
            {
                tracing::warn!(%error, "scratch directory not removed at quit");
            }
        })
        .discard()
        .chain(iced::exit())
    }
}
