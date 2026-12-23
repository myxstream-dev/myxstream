//! Instrumentation capture and queued root requests.

use super::{
    App, AudioMessage, CollectSemantics, ControlMessage, Due, EditorMessage, FocusChange, Message,
    RootRequest, Screen, Task, Workspace, focus_reveal_task, focusable,
};
#[cfg(feature = "instrument")]
use super::{AudioSlot, ControlSlot, ControlTimer, EditorSlot, blocking};

impl App {
    // ---- instrument ------------------------------------------------------

    #[cfg(feature = "instrument")]
    pub(super) fn instrument(&mut self, event: crate::instrument::Event) -> Task<Message> {
        use crate::instrument::{self, Event};
        match event {
            Event::Tick => {
                let pending = self.capture_pending();
                let Some(state) = self.instrument.as_mut() else {
                    return Task::none();
                };
                if !state.begin() {
                    return Task::none();
                }
                let settled = state.settled_state(pending);
                let dir = state.dir().to_path_buf();
                Task::perform(
                    blocking(move || {
                        if let Err(error) = instrument::publish_settled(&dir, settled) {
                            tracing::warn!(%error, "instrument: settled state not written");
                        }
                        instrument::take_request(&dir)
                    }),
                    |taken| {
                        Message::Instrument(Event::Requested(match taken {
                            Some(Ok(target)) => target,
                            Some(Err(error)) => {
                                tracing::warn!(%error, "instrument: dump request refused");
                                None
                            }
                            None => None,
                        }))
                    },
                )
            }
            Event::Requested(None) => {
                let Some(state) = self.instrument.as_mut() else {
                    return Task::none();
                };
                state.end();
                Task::none()
            }
            Event::Requested(Some(target)) => {
                if self.instrument.is_none() {
                    return Task::none();
                }
                CollectSemantics::task().map(move |tree| {
                    Message::Instrument(Event::Collected {
                        // clone: the target travels with each yielded tree (once).
                        target: target.clone(),
                        tree,
                    })
                })
            }
            Event::Collected { target, tree } => {
                if self.instrument.is_none() {
                    return Task::none();
                }
                let window = instrument::window_info(
                    self.window_size.width,
                    self.window_size.height,
                    self.scale_factor,
                    self.skin.roles().bg,
                );
                let document = instrument::dump_document(&tree, &window);
                Task::perform(
                    blocking(move || {
                        instrument::write_dump(&target, &document)
                            .map(|()| target)
                            .map_err(|error| error.to_string())
                    }),
                    |written| {
                        Message::Instrument(Event::Written(
                            written.unwrap_or_else(|| Err("dump writer stopped".to_owned())),
                        ))
                    },
                )
            }
            Event::Written(result) => {
                let Some(state) = self.instrument.as_mut() else {
                    return Task::none();
                };
                state.end();
                match result {
                    Ok(target) => {
                        tracing::debug!(target = %target.display(), "instrument: dump written");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "instrument: dump not written");
                    }
                }
                Task::none()
            }
        }
    }

    #[cfg(feature = "instrument")]
    pub(super) fn capture_pending(&self) -> crate::instrument::PendingState {
        use crate::instrument::PendingState;

        let now = self.now();
        let AudioSlot::Registered(audio) = &self.screens.audio;
        let (mut animations, mut replies, mut queued) = audio.capture_pending(now);
        if let ControlSlot::Registered(control) = &self.screens.control {
            let pending = control.capture_pending(now);
            animations += pending.0;
            replies += pending.1;
            queued += pending.2;
        }
        if let EditorSlot::Registered(editor) = &self.screens.editor {
            let pending = editor.capture_pending(self.inspector_state);
            replies += pending.0;
            queued += pending.1;
        }
        replies += usize::from(self.key_check_in_flight.is_some());
        queued += self.pending_keys.len();
        let pending_transition_deadlines = self
            .deadlines
            .iter()
            .filter(|deadline| {
                matches!(
                    deadline.due,
                    Due::PlacementRestore
                        | Due::OpenFullConfirm(_)
                        | Due::EditorCommit(_)
                        | Due::EditorPreview(_)
                        | Due::Control(
                            ControlTimer::Preview
                                | ControlTimer::Hold
                                | ControlTimer::Assign
                                | ControlTimer::SetupReady
                                | ControlTimer::SetupArmRetry
                                | ControlTimer::FaceReady
                                | ControlTimer::DeckSwitch
                                | ControlTimer::ThemeFrame
                        )
                        | Due::InspectorDeadline(_)
                        | Due::Screen(_, _)
                )
            })
            .count();
        PendingState {
            pending_animations: animations,
            pending_transition_deadlines,
            root_replies_in_flight: replies,
            queued_messages: queued,
        }
    }

    // ---- requests from screens ------------------------------------------

    pub(super) fn process_requests(&mut self, requests: Vec<RootRequest>) -> Task<Message> {
        let tasks: Vec<_> = requests
            .into_iter()
            .map(|request| self.process_request(request))
            .collect();
        Task::batch(tasks)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive dispatcher keeps every screen request's root effect visible"
    )]
    pub(super) fn process_request(&mut self, request: RootRequest) -> Task<Message> {
        match request {
            RootRequest::SelectWorkspace(workspace) => self.select_workspace(workspace),
            RootRequest::ShowAudioTarget { channel_id, mix_id } => {
                let workspace = self.select_workspace(Workspace::Audio);
                let reveal = self.audio_call(move |screen, ctx| {
                    screen.update(
                        AudioMessage::ShowRequestedTarget { channel_id, mix_id },
                        ctx,
                    )
                });
                Task::batch([workspace, reveal])
            }
            RootRequest::OpenFullWindow => self.open_full(),
            RootRequest::RestoreWindow => self.restore_window(),
            RootRequest::CloseOverlay {
                entry,
                restore_focus,
                focus_revision,
            } => {
                let closed = self.overlays.close(&entry, restore_focus);
                self.after_close(closed, focus_revision)
            }
            RootRequest::FocusFirst(entry) => CollectSemantics::task().map(move |tree| {
                Message::FocusFirst {
                    // clone: the message names the entry, per yielded tree.
                    entry: entry.clone(),
                    tree,
                }
            }),
            RootRequest::FocusTextInput(id) => self.apply_focus_change(Some(FocusChange {
                id,
                text_input: true,
            })),
            RootRequest::FocusControl(id) => {
                // Always released: `text_input_focused` is read on each key, so
                // a field the pointer focused since then is not in it yet.
                self.text_input_focused = false;
                Task::batch([
                    iced::advanced::widget::operate(focusable::unfocus()),
                    focus_reveal_task(id),
                ])
            }
            RootRequest::EditorTab(tab) => self.dispatch(Message::Editor(EditorMessage::Tab(tab))),
            RootRequest::RevealFocusedSelection(id) => focus_reveal_task(id),
            RootRequest::ChooseFile { owner, entry, kind } => {
                if let Some(entry) = &entry
                    && !self.overlays.begin_native_child(entry)
                {
                    tracing::debug!("a native chooser needs its owner on top");
                    return Task::none();
                }
                self.file_dialogs_open += 1;
                let chooser = self.platform.files.choose(kind);
                Task::perform(chooser, move |result| {
                    let refused = result.is_err();
                    let path = result.unwrap_or_else(|error| {
                        tracing::warn!(%error, "file chooser unavailable");
                        None
                    });
                    Message::FileChosen {
                        owner,
                        // clone: the result names the owning entry (once).
                        entry: entry.clone(),
                        kind,
                        path,
                        refused,
                    }
                })
            }
            RootRequest::SetPreference(change) => self.set_preference(change),
            RootRequest::RefreshClipboard => self.refresh_clipboard(),
            RootRequest::Announce(text) => {
                self.announce(&text);
                Task::none()
            }
            RootRequest::ScheduleEditorCommit { at, generation } => {
                self.schedule(at, Due::EditorCommit(generation))
            }
            RootRequest::ScheduleEditorPreview { at, generation } => {
                self.schedule(at, Due::EditorPreview(generation))
            }
            RootRequest::ScheduleControl { at, timer } => self.schedule(at, Due::Control(timer)),
            RootRequest::CancelControl(timer) => {
                self.cancel(Due::Control(timer));
                Task::none()
            }
            RootRequest::ScheduleAudioTick(Some(at)) => self.schedule(at, Due::AudioTick),
            RootRequest::ScheduleAudioTick(None) => {
                self.cancel(Due::AudioTick);
                Task::none()
            }
            RootRequest::AudioError(text) => self.audio_error(&text),
            RootRequest::Notification {
                source,
                title,
                text,
                severity,
                persistent,
            } => self.notification(source, title, text, severity, persistent),
            RootRequest::Inspector(request) => self.inspector_request(request),
            RootRequest::Schedule(at, screen, due) => self.schedule(at, Due::Screen(screen, due)),
            RootRequest::OpenProfilesScreen {
                device,
                profile,
                opener,
            } => self.open_deck_profiles(device, profile, opener),
            RootRequest::OpenDiagnostics(owner) => {
                self.settings_call(|settings, ctx| settings.open_diagnostics(owner, ctx))
            }
            RootRequest::AddAsNewDeck(device) => Task::batch([
                self.select_workspace(Workspace::Control),
                self.control_update(ControlMessage::SetupAddAsNew(device)),
            ]),
            RootRequest::SettingsResetStarted(device) => {
                self.control_update(ControlMessage::SettingsResetStarted(device))
            }
            RootRequest::SettingsResetFailed(device) => {
                self.control_update(ControlMessage::SettingsResetFailed(device))
            }
        }
    }
}
