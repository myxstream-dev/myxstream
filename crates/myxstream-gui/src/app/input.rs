//! Desk focus, keyboard routing and accessibility actions.

use super::{
    ActivationKey, App, ArrowOutcome, CollectSemantics, ControlMessage, ControlSlot, Direction,
    DismissReason, Due, FocusChange, FocusId, KEY_FOCUS_TIMEOUT, Key, KeyChord, KeyRoute,
    LiveAction, Message, Modifiers, Named, Physical, Point, Rectangle, RestorePlan, ScreenKey,
    SemanticTree, Size, Task, TextEntryFocus, Workspace, a11y, a11y_view, collect_for_a11y,
    desk_focus_anchors, focusable, keyboard, shell, usable_node,
};

impl App {
    /// Each desk keeps its own focus across a switch.
    /// Both desks stay mounted, but a hidden desk takes no operations, so
    /// iced's focus is brought back in line with the model here:
    ///
    /// 1. a control of the desk being left that has focus is remembered for
    ///    that desk and the model's focus is dropped, and iced's with it;
    /// 2. with nothing focused, the next turn's tree decides
    ///    ([`App::desk_focus_restore`]): the shown desk's remembered
    ///    control if it is visible and enabled, else the desk's focus
    ///    anchor, so assistive technology always has a focused element
    ///    (03b review, desk focus items 1 and 3).
    ///
    /// Under an open overlay focus is the overlay's, and nothing changes but
    /// a note of which desk the overlay's opener belongs to (item 2).
    pub(super) fn switch_desk_focus(
        &mut self,
        leaving: Workspace,
        shown: Workspace,
    ) -> Task<Message> {
        if self.overlays.background_blocked() {
            self.overlay_desk.get_or_insert(leaving);
            return Task::none();
        }
        if let Some(focused) = self.focus.focused().filter(|id| !shell::shell_owned(id)) {
            // A desk's own anchor is where focus parks, not a control the
            // user chose: the desk returns to its best anchor instead.
            let anchor = desk_focus_anchors(leaving).contains(&focused.0.as_str());
            // clone: the desk's memory keeps the control the model drops.
            let remembered = (!anchor).then(|| (focused.clone(), self.text_input_focused));
            self.desk_focus.set(leaving, remembered);
            self.focus.clear();
            self.text_input_focused = false;
        }
        let unfocus = iced::advanced::widget::operate(focusable::unfocus());
        if self.focus.focused().is_some() {
            return unfocus;
        }
        Task::batch([
            unfocus,
            CollectSemantics::task()
                .map(move |tree| Message::DeskFocusRestore { desk: shown, tree }),
        ])
    }

    /// A pointer click on the workspace strip activates the tab first, then
    /// enters the now-visible desk. The post-activation ordering matters:
    /// the clicked tab must not overwrite the desk's content focus.
    pub(super) fn pointer_enter_workspace(&mut self) -> Task<Message> {
        if self.overlays.background_blocked() {
            return Task::none();
        }
        self.focus.clear();
        self.text_input_focused = false;
        let unfocus = iced::advanced::widget::operate(focusable::unfocus());
        let screen = match self.workspace {
            Workspace::Audio => ScreenKey::Audio,
            Workspace::Control => ScreenKey::Control,
        };
        Task::batch([unfocus, self.screen_pointer_enter(screen)])
    }

    /// The turn after a desk switch (03b review, desk focus items 1 and 3):
    /// the remembered control takes focus only if the tree shows it visible
    /// and enabled; otherwise, or with nothing remembered, the desk's focus
    /// anchor does ([`desk_focus_anchors`]). A later switch, an overlay or a
    /// control focused in between wins.
    pub(super) fn desk_focus_restore(
        &mut self,
        desk: Workspace,
        tree: &SemanticTree,
    ) -> Task<Message> {
        if desk != self.workspace
            || self.overlays.background_blocked()
            || self.focus.focused().is_some()
        {
            return Task::none();
        }
        let remembered = self.desk_focus.take(desk).map(|(id, _)| id);
        let anchors = desk_focus_anchors(desk)
            .iter()
            .map(|anchor| FocusId((*anchor).to_owned()));
        let target = remembered.into_iter().chain(anchors).find_map(|id| {
            let text_input =
                crate::models::focus::is_text_entry(usable_node(&tree.roots, &id)?.semantics.role);
            Some((id, text_input))
        });
        let Some((id, text_input)) = target else {
            return Task::none();
        };
        self.focus.focus(id.clone()); // clone: the model and the change each keep the id.
        self.apply_focus_change(Some(FocusChange { id, text_input }))
    }

    /// The turn after an overlay closed: its opener takes focus back. When
    /// the opener is not in the tree, the model's focus is cleared, and an
    /// opener on the desk now hidden becomes that desk's remembered control
    /// (03b review, desk focus item 2).
    pub(super) fn focus_restore(
        &mut self,
        plan: RestorePlan,
        tree: &SemanticTree,
    ) -> Task<Message> {
        let applies = self.overlays.top_id() == plan.top_after_close.as_ref()
            && self.focus.revision() == plan.focus_revision;
        let opener_desk = if self.overlays.background_blocked() {
            self.overlay_desk
        } else {
            self.overlay_desk.take()
        };
        if !applies {
            return Task::none();
        }
        let change = self.focus.restore(&plan, &self.overlays, tree);
        let focus = if change.is_some() {
            self.apply_focus_change(change)
        } else {
            if let (Some(opener), Some(desk)) = (plan.opener, opener_desk)
                && desk != self.workspace
                && !shell::shell_owned(&opener)
            {
                self.desk_focus.set(desk, Some((opener, false)));
            }
            self.focus.clear();
            if std::mem::replace(&mut self.text_input_focused, false) {
                iced::advanced::widget::operate(focusable::unfocus())
            } else {
                Task::none()
            }
        };
        let footer = if self.workspace == Workspace::Control && self.overlays.top().is_none() {
            self.control_update(ControlMessage::FocusChanged)
        } else {
            Task::none()
        };
        Task::batch([focus, footer])
    }

    // ---- keys ---------------------------------------------------------

    /// A key event `keyboard::listen` delivered. A press is resolved after
    /// reading whether a text entry holds iced's focus: a click can focus a
    /// field and an Escape the field consumes can leave it, neither of
    /// which reaches the focus model. Presses
    /// queue in arrival order with one focus check in flight, because iced
    /// runs separate tasks concurrently and their answers could cross.
    pub(super) fn key_arrived(&mut self, event: keyboard::Event) -> Task<Message> {
        let event_kind = match &event {
            keyboard::Event::KeyPressed { .. } => "press",
            keyboard::Event::KeyReleased { .. } => "release",
            keyboard::Event::ModifiersChanged(_) => "modifiers",
        };
        tracing::debug!(
            target: "myxstream_gui::keys",
            event = event_kind,
            queue_len = self.pending_keys.len(),
            check_in_flight = self.key_check_in_flight.is_some(),
            "key arrived"
        );
        if let keyboard::Event::ModifiersChanged(modifiers) = event {
            self.modifiers = modifiers;
            return if self.workspace == Workspace::Control && self.drag.is_dragging() {
                self.control_update(ControlMessage::ModifiersChanged)
            } else {
                Task::none()
            };
        }
        if !matches!(event, keyboard::Event::KeyPressed { .. }) {
            tracing::debug!(target: "myxstream_gui::keys", reason = "not a press", "key dropped");
            return Task::none();
        }
        if self.shutting_down() {
            tracing::debug!(target: "myxstream_gui::keys", reason = "shutting down", "key dropped");
            return Task::none();
        }
        if self.overlays.swallows_keys() {
            tracing::debug!(target: "myxstream_gui::keys", reason = "native child", "key dropped");
            return Task::none();
        }
        self.pending_keys.push_back(event);
        tracing::debug!(
            target: "myxstream_gui::keys",
            queue_len = self.pending_keys.len(),
            "key queued"
        );
        self.next_key_check()
    }

    /// Starts the focus check for the head of the queue, unless one runs.
    fn next_key_check(&mut self) -> Task<Message> {
        if self.key_check_in_flight.is_some() || self.pending_keys.is_empty() {
            return Task::none();
        }
        self.key_check_generation = self.key_check_generation.wrapping_add(1);
        let generation = self.key_check_generation;
        self.key_check_in_flight = Some(generation);
        tracing::debug!(
            target: "myxstream_gui::keys",
            generation,
            queue_len = self.pending_keys.len(),
            "key focus check started"
        );
        let focus = TextEntryFocus::task().map(move |text_entry_focused| Message::KeyResolved {
            generation,
            text_entry_focused,
        });
        let timeout = self.schedule(
            self.now() + KEY_FOCUS_TIMEOUT,
            Due::KeyFocusTimeout(generation),
        );
        Task::batch([focus, timeout])
    }

    /// The check answered: handle the oldest press, then check the next.
    pub(super) fn key_resolved(
        &mut self,
        generation: u64,
        text_entry_focused: bool,
        source: &'static str,
    ) -> Task<Message> {
        if self.key_check_in_flight != Some(generation) {
            tracing::debug!(
                target: "myxstream_gui::keys",
                generation,
                current_generation = ?self.key_check_in_flight,
                reason = "stale answer",
                "key focus answer dropped"
            );
            return Task::none();
        }
        self.key_check_in_flight = None;
        self.cancel(Due::KeyFocusTimeout(generation));
        let Some(event) = self.pending_keys.pop_front() else {
            tracing::debug!(
                target: "myxstream_gui::keys",
                generation,
                reason = "queue empty",
                "key focus answer dropped"
            );
            return Task::none();
        };
        tracing::debug!(
            target: "myxstream_gui::keys",
            generation,
            source,
            text_entry_focused,
            queue_len = self.pending_keys.len(),
            "key focus check answered"
        );
        self.text_input_focused = text_entry_focused;
        let handled = self.key(event);
        let next = self.next_key_check();
        Task::batch([handled, next])
    }

    fn key(&mut self, event: keyboard::Event) -> Task<Message> {
        let keyboard::Event::KeyPressed {
            modified_key,
            physical_key,
            modifiers,
            ..
        } = event
        else {
            return Task::none();
        };
        // Every key is swallowed while a native dialogue is open.
        if self.shutting_down() || self.overlays.swallows_keys() {
            tracing::debug!(
                target: "myxstream_gui::keys",
                reason = if self.shutting_down() {
                    "shutting down"
                } else {
                    "native child"
                },
                "resolved key dropped"
            );
            return Task::none();
        }
        self.trace_key_chord(&modified_key, physical_key, modifiers);
        let activation_key = match (&modified_key, physical_key) {
            (Key::Named(Named::Space), _) => Some(ActivationKey::Space),
            (
                Key::Named(Named::Enter),
                keyboard::key::Physical::Code(keyboard::key::Code::NumpadEnter),
            ) => Some(ActivationKey::Enter),
            (Key::Named(Named::Enter), _) => Some(ActivationKey::Return),
            _ => None,
        };
        let chord = KeyChord::new(modified_key, modifiers).physical(physical_key);
        if let Some(task) = self.key_shortcut(&chord) {
            return task;
        }
        self.key_chord(chord, activation_key)
    }

    /// Logs a chord without ever exposing printable text owned by an entry.
    fn trace_key_chord(&self, modified_key: &Key, physical_key: Physical, modifiers: Modifiers) {
        match modified_key {
            Key::Character(_) if self.text_input_focused => tracing::debug!(
                target: "myxstream_gui::keys",
                modified_key = "<text redacted>",
                ?physical_key,
                event_modifiers = ?modifiers,
                tracked_modifiers = ?self.modifiers,
                modifier_mismatch = modifiers != self.modifiers,
                "key chord built"
            ),
            _ => tracing::debug!(
                target: "myxstream_gui::keys",
                ?modified_key,
                ?physical_key,
                event_modifiers = ?modifiers,
                tracked_modifiers = ?self.modifiers,
                modifier_mismatch = modifiers != self.modifiers,
                "key chord built"
            ),
        }
    }

    /// Resolves and, when present, runs a window shortcut.
    fn key_shortcut(&mut self, chord: &KeyChord) -> Option<Task<Message>> {
        let context = self.shortcut_context();
        let shortcut = self.shortcuts.resolve(chord, &context);
        tracing::debug!(
            target: "myxstream_gui::keys",
            ?context,
            resolved = ?shortcut,
            "key shortcut resolved"
        );
        let action = shortcut?;
        let workspace_before = self.workspace;
        let task = self.live_action(action);
        tracing::debug!(
            target: "myxstream_gui::keys",
            route = "shortcut",
            ?action,
            ?workspace_before,
            workspace_after = ?self.workspace,
            task_units = task.units(),
            "key routed"
        );
        Some(task)
    }

    /// Sends a non-shortcut chord through its dedicated or screen route.
    #[expect(
        clippy::too_many_lines,
        reason = "the top-level key priority table is kept together for auditability"
    )]
    fn key_chord(
        &mut self,
        chord: KeyChord,
        activation_key: Option<ActivationKey>,
    ) -> Task<Message> {
        let modifiers = chord.modifiers;
        let plain = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
        match &chord.key {
            Key::Named(Named::Tab) if plain => {
                let enters_tray = self.workspace == Workspace::Control && {
                    // clone: the routing check reads the focus while the split borrows it.
                    let focused = self.focus.focused().cloned();
                    let (screens, mut ctx) = self.split(ScreenKey::Control);
                    matches!(
                        &screens.control,
                        ControlSlot::Registered(screen)
                            if screen.routes_container_tab(focused.as_ref(), &mut ctx)
                    )
                };
                if enters_tray && !modifiers.shift() {
                    return self.key_screen_route(
                        "container tab",
                        &KeyRoute::Key {
                            chord,
                            focused: self.focus.focused().cloned(),
                        },
                    );
                }
                let backwards = modifiers.shift();
                tracing::debug!(
                    target: "myxstream_gui::keys",
                    route = "tab",
                    backwards,
                    outcome = "collect semantics",
                    "key routed"
                );
                CollectSemantics::task().map(move |tree| Message::FocusTab { backwards, tree })
            }
            Key::Named(Named::Escape) if plain && !modifiers.shift() => {
                if let Some(dismissal) = self.overlays.request_dismiss_top(DismissReason::Escape) {
                    tracing::debug!(
                        target: "myxstream_gui::keys",
                        route = "escape",
                        outcome = "dismiss top overlay",
                        "key routed"
                    );
                    self.dismiss(&dismissal)
                } else if self.overlays.background_blocked() {
                    tracing::debug!(
                        target: "myxstream_gui::keys",
                        route = "escape",
                        outcome = "blocked by overlay",
                        "key routed"
                    );
                    Task::none()
                } else {
                    self.key_screen_route("escape", &KeyRoute::Escape)
                }
            }
            _ if chord.mnemonic().is_some() => {
                let letter = chord.mnemonic().unwrap_or_default();
                let scope = self.overlays.top_id().cloned(); // clone: the route names the scope.
                self.key_screen_route("mnemonic", &KeyRoute::Mnemonic { letter, scope })
            }
            Key::Named(Named::Enter | Named::Space) if plain && !modifiers.shift() => {
                let key = activation_key.unwrap_or(ActivationKey::Return);
                if let Some(check) = self.default_activation_check(key) {
                    return check;
                }
                match self.focus.focused().cloned() {
                    // clone: above, the route carries the focused id.
                    Some(focused) => {
                        self.focus.keyboard_used();
                        self.key_screen_route(
                            "activation",
                            &KeyRoute::Activate {
                                target: focused,
                                key,
                            },
                        )
                    }
                    None => self.key_screen_route(
                        "screen",
                        &KeyRoute::Key {
                            chord,
                            focused: None,
                        },
                    ),
                }
            }
            Key::Named(
                named @ (Named::ArrowUp | Named::ArrowDown | Named::ArrowLeft | Named::ArrowRight),
            ) if plain && !modifiers.shift() => {
                let direction = match named {
                    Named::ArrowUp => Direction::Up,
                    Named::ArrowDown => Direction::Down,
                    Named::ArrowLeft => Direction::Left,
                    _ => Direction::Right,
                };
                match self.focus.arrow(direction) {
                    ArrowOutcome::Roved { group, active } => {
                        self.key_screen_route("arrow roved", &KeyRoute::Roved { group, active })
                    }
                    ArrowOutcome::Forward(focused) => self.key_screen_route(
                        "arrow forwarded",
                        &KeyRoute::Key {
                            chord,
                            focused: Some(focused),
                        },
                    ),
                    ArrowOutcome::Unfocused => self.key_screen_route(
                        "arrow unfocused",
                        &KeyRoute::Key {
                            chord,
                            focused: None,
                        },
                    ),
                }
            }
            _ => {
                let focused = self.focus.focused().cloned(); // clone: the route carries the focused id.
                self.key_screen_route("screen", &KeyRoute::Key { chord, focused })
            }
        }
    }

    pub(super) fn default_action(&self) -> Option<&FocusId> {
        if self.overlays.background_blocked() {
            return None;
        }
        let screen = match self.workspace {
            Workspace::Audio => ScreenKey::Audio,
            Workspace::Control => ScreenKey::Control,
        };
        self.default_actions.slot(screen)
    }

    fn default_activation_check(&self, key: ActivationKey) -> Option<Task<Message>> {
        if !matches!(key, ActivationKey::Return | ActivationKey::Enter)
            || self.text_input_focused
            || self.default_action().is_none()
        {
            return None;
        }
        tracing::debug!(
            target: "myxstream_gui::keys",
            route = "default activation check",
            outcome = "collect semantics",
            "key routed"
        );
        Some(CollectSemantics::task().map(move |tree| Message::ActivationResolved { key, tree }))
    }

    pub(super) fn activation_resolved(
        &mut self,
        key: ActivationKey,
        tree: &SemanticTree,
    ) -> Task<Message> {
        if self.text_input_focused || self.overlays.background_blocked() {
            return Task::none();
        }
        let focused = self.focus.focused().cloned();
        let focused_activates = focused.as_ref().is_some_and(|id| {
            usable_node(&tree.roots, id).is_some_and(|node| node.semantics.actions.press)
                || id.0 == shell::ids::HEADER_TABS
        });
        let target = if focused_activates {
            focused.clone() // clone: the unresolved fallback still needs the focused target.
        } else {
            self.default_action().cloned().filter(|id| {
                usable_node(&tree.roots, id).is_some_and(|node| node.semantics.actions.press)
            })
        };
        let Some(target) = target else {
            return match focused {
                Some(target) => {
                    self.key_screen_route("activation", &KeyRoute::Activate { target, key })
                }
                None => self.key_screen_route(
                    "screen",
                    &KeyRoute::Key {
                        chord: KeyChord::named(Named::Enter, Modifiers::empty()),
                        focused: None,
                    },
                ),
            };
        };
        self.focus.keyboard_used();
        self.key_screen_route("activation", &KeyRoute::Activate { target, key })
    }

    /// Routes an uncaptured keyboard event and records the observable outcome.
    /// The route kind is logged instead of its full payload so ignored text
    /// input can never put typed content in the journal.
    fn key_screen_route(&mut self, route_kind: &'static str, route: &KeyRoute) -> Task<Message> {
        let targets = self.key_targets();
        let workspace_before = self.workspace;
        let focus_before = self.focus.focused().map(|id| id.0.clone()); // clone: the trace keeps the pre-route focus across mutation.
        let task = self.route_key(route);
        tracing::debug!(
            target: "myxstream_gui::keys",
            route = route_kind,
            ?targets,
            ?workspace_before,
            workspace_after = ?self.workspace,
            ?focus_before,
            focus_after = ?self.focus.focused(),
            task_units = task.units(),
            "key screen route completed"
        );
        task
    }

    fn live_action(&mut self, action: LiveAction) -> Task<Message> {
        #[cfg(any(test, feature = "test-support"))]
        self.fired.push(action);
        match action {
            LiveAction::WorkspaceAudio => self.select_workspace(Workspace::Audio),
            LiveAction::WorkspaceControl => self.select_workspace(Workspace::Control),
            LiveAction::OpenFullWindow => self.open_full(),
            LiveAction::ToggleKeyboardReference | LiveAction::AudioSettings => {
                self.screen_shortcut(ScreenKey::Shell, action)
            }
            LiveAction::AudioSaveProfile
            | LiveAction::AudioSaveProfileAs
            | LiveAction::AudioDeleteProfile
            | LiveAction::AudioOpenProfiles
            | LiveAction::AudioApplications
            | LiveAction::AudioAddInput
            | LiveAction::AudioAddOutput
            | LiveAction::AudioDrawerClearSelection => {
                self.screen_shortcut(ScreenKey::Audio, action)
            }
            LiveAction::ControlSearch
            | LiveAction::ControlPagePrevious
            | LiveAction::ControlPageNext
            | LiveAction::ControlActionsSelected
            | LiveAction::ControlActionsDials
            | LiveAction::ControlUndo
            | LiveAction::ControlRedo
            | LiveAction::ControlToggleRail => self.screen_shortcut(ScreenKey::Control, action),
        }
    }

    /// The screens a key route goes to: the top overlay's owner, or the
    /// shell and the visible desk.
    fn key_targets(&self) -> Vec<ScreenKey> {
        if let Some(top) = self.overlays.top() {
            return vec![top.owner];
        }
        // The compact mixer and the recovery view are the Audio Desk's rows
        // whichever desk was shown: the hidden Control Desk takes no keys.
        let desk = match self.workspace {
            _ if self.layout.audio_small() => ScreenKey::Audio,
            Workspace::Audio => ScreenKey::Audio,
            Workspace::Control => ScreenKey::Control,
        };
        vec![ScreenKey::Shell, desk]
    }

    pub(super) fn route_key(&mut self, route: &KeyRoute) -> Task<Message> {
        #[cfg(any(test, feature = "test-support"))]
        self.routed.push(route.clone()); // clone: the test record keeps its own copy.
        let targets = self.key_targets();
        let mut tasks = Vec::new();
        for target in targets {
            tasks.push(self.screen_key(target, route));
        }
        Task::batch(tasks)
    }

    // ---- accessibility ------------------------------------------------

    pub(super) fn a11y_event(&mut self, event: a11y::Event) -> Task<Message> {
        match event {
            a11y::Event::Ready(commands) => {
                if !self.shutting_down() {
                    self.a11y.attach(Box::new(commands));
                }
                Task::none()
            }
            a11y::Event::Active(active) => {
                tracing::debug!(active, "accessibility: assistive technology listening");
                let now = self.now();
                let refresh = self.a11y.set_active(active, now);
                self.a11y_refresh(refresh)
            }
            a11y::Event::Action(request) => self.a11y_action(&request),
            a11y::Event::Stopped => {
                self.a11y.detach();
                Task::none()
            }
        }
    }

    /// Collects now, or schedules the deferred collection.
    pub(super) fn a11y_refresh(&mut self, refresh: a11y::Refresh) -> Task<Message> {
        match refresh {
            a11y::Refresh::None => Task::none(),
            a11y::Refresh::Now => collect_for_a11y(),
            a11y::Refresh::At(at) => self.schedule(at, Due::A11yCollect),
        }
    }

    /// An action request becomes what the same key or click sends: focus
    /// moves as a Tab would, a click is the control's activation (or its
    /// mnemonic), a step is Up/Down on it, a value is routed as typed text.
    /// Nothing reaches the window while a native dialogue swallows its keys.
    fn a11y_action(&mut self, request: &accesskit::ActionRequest) -> Task<Message> {
        if self.shutting_down() || self.overlays.swallows_keys() {
            return Task::none();
        }
        let anchor = self.a11y.target(request.target_node).map(|target| {
            let bounds = target.bounds;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "semantic f64 coordinates originated as iced f32 layout coordinates"
            )]
            Rectangle::new(
                Point::new(bounds.x as f32, bounds.y as f32),
                Size::new(bounds.w as f32, bounds.h as f32),
            )
        });
        let Some(request) = self.a11y.request(request) else {
            tracing::debug!(
                action = ?request.action,
                node = ?request.target_node,
                "accessibility: action request not routable"
            );
            return Task::none();
        };
        match request {
            a11y::Request::Focus { id, text_input } => {
                self.focus.keyboard_used();
                self.focus.focus(id.clone()); // clone: the model and the change each keep the id.
                self.apply_focus_change(Some(FocusChange { id, text_input }))
            }
            a11y::Request::Activate {
                id,
                text_input,
                takes_focus,
            } => {
                // An activation-only anchor (no focus action: a tab, a menu
                // row, a toast's close button) activates without moving
                // focus, as a pointer click on it does; the focused field
                // keeps focus and commits nothing.
                if !takes_focus {
                    return self.route_key(&KeyRoute::Activate {
                        target: id,
                        key: ActivationKey::Accessibility,
                    });
                }
                // As a pointer click does: the control takes focus, then
                // activates, so an overlay it opens records it as the
                // opener.
                self.focus.focus(id.clone()); // clone: the model and the change each keep the id.
                let focus = self.apply_focus_change(Some(FocusChange {
                    id: id.clone(), // clone: the change and the route each carry the id.
                    text_input,
                }));
                let route = match (id.0.as_str(), anchor) {
                    (crate::screens::control_desk::DEVICE_SELECT_FOCUS, Some(anchor)) => {
                        self.control_update(ControlMessage::OpenDeviceSelect(anchor))
                    }
                    (crate::screens::control_desk::PROFILE_SELECT_FOCUS, Some(anchor)) => {
                        self.control_update(ControlMessage::OpenProfileSelect(anchor))
                    }
                    _ => self.route_key(&KeyRoute::Activate {
                        target: id,
                        key: ActivationKey::Accessibility,
                    }),
                };
                Task::batch([focus, route])
            }
            a11y::Request::Mnemonic(letter) => {
                let scope = self.overlays.top_id().cloned(); // clone: the route names the scope.
                self.route_key(&KeyRoute::Mnemonic { letter, scope })
            }
            a11y::Request::Step { target, up } => {
                let key = if up { Named::ArrowUp } else { Named::ArrowDown };
                self.route_key(&KeyRoute::Key {
                    chord: KeyChord::named(key, keyboard::Modifiers::empty()),
                    focused: Some(target),
                })
            }
            a11y::Request::SetValue { target, text } => {
                self.route_key(&KeyRoute::SetValue { target, text })
            }
        }
    }

    /// `Accessible.announce` / the banner's live region.
    pub(super) fn announce(&mut self, text: &str) {
        let view = a11y_view(&self.focus, &self.overlays, self.scale_factor);
        self.a11y.announce(text, &view);
    }
}
