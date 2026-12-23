//! Dispatch of Audio Desk messages.

use iced::Task;
use myxstream_widgets::audio::{IconGridEvent, PickerOutcome};

use super::{AudioDesk, Dialog, MenuKind, Message, OpenDialog, ProfileBusy, PromptIntent, rpc};
use crate::app::RootCtx;

impl AudioDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive reducer keeps every Audio Desk transition visible"
    )]
    #[expect(
        clippy::match_same_arms,
        reason = "inspector messages are consumed by its pre-router and remain explicit here for exhaustiveness"
    )]
    pub(super) fn dispatch(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        // clone: the inspector pre-router may consume the message before the desk fallback.
        if let Some(task) = self.inspector_message(message.clone(), ctx) {
            return task;
        }
        match message {
            Message::Refresh => {
                self.refresh(ctx);
                Task::none()
            }
            Message::Tick => self.tick(ctx),
            Message::ShowRequestedOutput(output) => self.show_output(&output, ctx),
            Message::ShowRequestedTarget { channel_id, mix_id } => {
                self.show_target(channel_id, mix_id, ctx)
            }
            Message::Matrix(event) => self.matrix_event(event, ctx),
            Message::MatrixMeasured(size) => self.scroll_to_cursor(size, ctx),
            Message::ClearSelection => {
                self.clear_selection(ctx);
                Task::none()
            }
            Message::Level(target, level) => self.request_level(target, level, ctx),
            Message::ToggleMute(target) => self.toggle_mute(target, ctx),
            Message::Focus(id) => {
                ctx.focus().focus(id);
                Task::none()
            }
            Message::InspectorFocus {
                root,
                target,
                requested_at,
                tree,
            } => {
                let change = ctx
                    .focus()
                    .focus_scoped_target(&tree, root, &target, requested_at);
                if let Some(change) = change {
                    if change.text_input {
                        ctx.focus_text_input(change.id);
                    } else {
                        ctx.focus_control(change.id);
                    }
                }
                Task::none()
            }
            Message::OpenProfiles(bounds) => {
                self.open_menu(MenuKind::Profile, bounds, ctx);
                Task::none()
            }
            Message::OpenApplicationSelect { app, bounds } => {
                self.open_menu(MenuKind::Application(app), bounds, ctx);
                Task::none()
            }
            Message::OpenInputSources(bounds) => {
                self.open_menu(MenuKind::InputSource, bounds, ctx);
                Task::none()
            }
            Message::OpenOutputDevices(bounds) => {
                self.open_menu(MenuKind::OutputDevice, bounds, ctx);
                Task::none()
            }
            Message::OpenCellSendPoints(bounds) => {
                self.open_menu(MenuKind::CellSendPoint, bounds, ctx);
                Task::none()
            }
            Message::OpenEffectKinds(bounds) => {
                self.open_menu(MenuKind::EffectAdd, bounds, ctx);
                Task::none()
            }
            Message::OpenOutputEffectKinds(bounds) => {
                self.open_menu(MenuKind::OutputEffectAdd, bounds, ctx);
                Task::none()
            }
            Message::OpenDuckingTriggers(bounds) => {
                self.open_menu(MenuKind::DuckingTrigger, bounds, ctx);
                Task::none()
            }
            Message::AnchorFound { menu, bounds } => {
                if let Some(bounds) = bounds {
                    self.open_menu(menu, bounds, ctx);
                }
                Task::none()
            }
            Message::Menu(event) => self.menu_event(event, ctx),
            Message::SaveProfile => self.save_profile(ctx),
            Message::DeleteProfile => self.request_delete_profile(ctx),
            Message::ConfirmDeleteProfile => self.confirm_delete_profile(ctx),
            Message::ConfirmProfileLoadSave => self.confirm_profile_load_save(ctx),
            Message::ConfirmProfileLoadDiscard => self.confirm_profile_load_discard(ctx),
            Message::ConfirmDestructive => self.confirm_destructive(ctx),
            Message::OpenPrompt(intent) => {
                if intent == PromptIntent::Profile && self.busy.is_some() {
                    return Task::none();
                }
                self.open_dialog(
                    Dialog::Prompt {
                        intent,
                        text: String::new(),
                    },
                    ctx,
                );
                Task::none()
            }
            Message::PromptEdited(text) => {
                if let Some(OpenDialog {
                    dialog: Dialog::Prompt { text: value, .. },
                    ..
                }) = &mut self.dialog
                {
                    *value = text;
                }
                Task::none()
            }
            Message::PromptAccept => self.submit_prompt(ctx),
            Message::OpenApplications => {
                self.open_dialog(Dialog::Applications { provisional: None }, ctx);
                Task::none()
            }
            Message::OpenApplicationsForInput(channel) => {
                self.open_dialog(
                    Dialog::Applications {
                        provisional: Some(channel),
                    },
                    ctx,
                );
                Task::none()
            }
            Message::AssignApplication { app, channel } => {
                Self::assign(&app, channel.as_deref(), ctx)
            }
            Message::OpenIcon(target) => self.open_icon(target, ctx),
            Message::IconSearch(query) => {
                if let Some(picker) = self.picker() {
                    picker.set_query(&query);
                }
                Task::none()
            }
            Message::IconReturn => {
                let outcome = self
                    .picker()
                    .map_or(PickerOutcome::None, |picker| picker.return_pressed());
                self.icon_outcome(outcome, ctx)
            }
            Message::IconGrid(event) => {
                let outcome = self
                    .picker()
                    .map_or(PickerOutcome::None, |picker| match event {
                        IconGridEvent::Highlight(index) => {
                            picker.move_to(i64::try_from(index).unwrap_or(i64::MAX));
                            PickerOutcome::Moved
                        }
                        IconGridEvent::Apply(index) => picker.apply(index),
                        IconGridEvent::Key(key) => picker.key(key),
                    });
                self.icon_outcome(outcome, ctx)
            }
            Message::IconUseLetter => {
                let outcome = self
                    .picker()
                    .map_or(PickerOutcome::None, |picker| picker.use_letter());
                self.icon_outcome(outcome, ctx)
            }
            Message::IconUseSelected => {
                let outcome = self
                    .picker()
                    .map_or(PickerOutcome::None, |picker| picker.use_selected());
                self.icon_outcome(outcome, ctx)
            }
            Message::RequestSourceSwitch {
                channel,
                source,
                apps,
            } => {
                self.request_source_switch(channel, source, apps, ctx);
                Task::none()
            }
            Message::ConfirmSource => self.confirm_source(ctx),
            Message::CloseDialog => {
                self.close_dialog(ctx);
                Task::none()
            }
            Message::InspectorFrame(at) => {
                let was_animating = self.inspector.animating;
                self.inspector.progress =
                    self.inspector.animation.interpolate(0.0_f32, 1.0_f32, at);
                self.inspector.animating = self.inspector.animation.is_animating(at);
                if !self.inspector.animating && self.inspector.progress <= f32::EPSILON {
                    self.closing_selection = None;
                }
                if was_animating
                    && !self.inspector.animating
                    && self.inspector.progress >= 1.0 - f32::EPSILON
                {
                    // The sliding panel's primary control is clipped out of
                    // the semantic tree at frame zero. Resolve the request
                    // again once its endpoint is actually drawn.
                    self.focus_primary(ctx)
                } else {
                    Task::none()
                }
            }
            // A frame waiting in the slot only re-arms the deadline (in
            // `update`); a swallowed press does nothing by design.
            Message::MeterFrame | Message::Swallow => Task::none(),
            Message::LevelRpc { target, result } => {
                let ready = self
                    .writes
                    .complete(ctx.now().into(), &target, result.is_ok());
                if let Err(error) = result {
                    ctx.report_audio_error(error);
                }
                ready.map_or_else(Task::none, |dispatch| Self::write(dispatch, ctx))
            }
            Message::ProfileRpc { serial, result } => {
                if serial != self.busy_serial {
                    if let Err(error) = result {
                        ctx.report_audio_error(error);
                    }
                    return Task::none();
                }
                match result {
                    Ok(()) if self.busy == Some(ProfileBusy::Saving) => {
                        if let Some(load) = self.pending_profile_load.take()
                            && Self::profile_load_is_current(ctx.audio().model(), &load)
                        {
                            self.busy = Some(ProfileBusy::Loading);
                            return rpc::load_profile(ctx.audio().handle(), load.chosen_id, serial);
                        }
                        self.busy = None;
                    }
                    Ok(()) => {
                        self.busy = None;
                        self.pending_profile_load = None;
                    }
                    Err(error) => {
                        self.busy = None;
                        self.pending_profile_load = None;
                        ctx.report_audio_error(error);
                    }
                }
                Task::none()
            }
            Message::Rpc(result) => {
                if let Err(error) = result {
                    ctx.report_audio_error(error);
                }
                Task::none()
            }
            Message::InspectorRpc { write, result } => match result {
                Ok(()) => Task::none(),
                Err(failure) => {
                    let task = self.inspector_rpc_failed(write, &failure, ctx);
                    ctx.report_audio_error(failure.text);
                    task
                }
            },
            Message::Latencies(result) => {
                match result {
                    Ok(reports) => self.latencies = reports,
                    Err(error) => ctx.report_audio_error(error),
                }
                Task::none()
            }
            Message::CellTab(_)
            | Message::InputTab(_)
            | Message::OutputTab(_)
            | Message::RouteCell
            | Message::UnrouteCell
            | Message::CellBalance(_)
            | Message::CellSendPoint(_)
            | Message::OpenDucking
            | Message::Ducking(_)
            | Message::DuckingTrigger(_)
            | Message::ClearDucking
            | Message::NameEdited(_)
            | Message::CommitName
            | Message::PickColour(_)
            | Message::InputSource(_)
            | Message::Boost(_)
            | Message::RemoveInput
            | Message::RemoveOutput
            | Message::Unpin(_)
            | Message::Pin(_)
            | Message::EffectOpen(_)
            | Message::EffectAdd(_)
            | Message::EffectMove { .. }
            | Message::EffectToggle(_)
            | Message::EffectRemove(_)
            | Message::EffectParameter { .. }
            | Message::EffectReset(_)
            | Message::EffectPreset { .. }
            | Message::EffectEqAdd(_)
            | Message::EffectEqRemove(_)
            | Message::EffectEqSelect { .. }
            | Message::EffectKind { .. }
            | Message::EffectUndo(_)
            | Message::EffectGraph { .. }
            | Message::EffectReorder { .. }
            | Message::EffectAddKind(_)
            | Message::EffectAddSelected
            | Message::OutputEffectOpen(_)
            | Message::OutputEffectAddKind(_)
            | Message::OutputEffectAddSelected
            | Message::OutputDevice(_)
            | Message::OutputDelay(_)
            | Message::AlignOutputs
            | Message::PlayTestClick
            | Message::Limiter(_, _)
            | Message::RemoveLimiter
            | Message::LimiterGraph(_)
            | Message::Loudness(_)
            | Message::RemoveLoudness
            | Message::ResetLoudness
            | Message::OpenControlDesk => Task::none(),
        }
    }
}
