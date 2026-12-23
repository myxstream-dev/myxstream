//! Live slot composition, command admission and last accepted faces.

use std::sync::Arc;

use myxstream_actions::{
    ContextId, Settings,
    events::{OutputCommand, PictureBudget, ProviderCommand},
    manifest::FaceRead,
    presentation::{
        ChildIdentity, ClockTimer, DialPosition, LegacyFaceField, NativeFace, NativePresentation,
        WheelFace,
    },
};
use myxstream_deck_model::containers::ChildSlot;
use serde_json::Value;
use tokio::sync::watch;

use super::super::{
    Actor,
    context::{Child, Context, FaceFailure, Validity},
    outcome,
    run::{is_audio, is_handler, is_system},
    services::{ControlRows, HostSnapshot},
    target_device,
};
use super::composition::{composition_label, failure_band, wheel_readout};
use super::projections::{audio_target_name, media_report_face, media_state};
use super::{
    CompositionSources, Feedback, View, active, audio, child_view, clock_face, composition_child,
    countdown_text, empty_container_readout, failure_withdraws_face, feedback_of, held,
    infobar_face, is_container, key_composition, key_face, level_dial_face, missing_diagnostic,
    multimedia_face, own_readout, plain_readout, presented_state, timer_key_face,
    unconfigured_volume_face, volume_face, world_clock_face,
};
use crate::manifests::ActionKind;

fn snapshot_pending<T>(snapshot: &watch::Receiver<T>) -> bool {
    // A closed watch can still hold a final unread publication.
    snapshot
        .has_changed()
        .unwrap_or_else(|_| snapshot.borrow().has_changed())
}

impl Actor {
    /// Presents every context again (the audio rows or deck state changed,
    /// or one action changed what another shows).
    pub(in crate::host) fn present_all(&mut self) {
        self.present_ordered(None);
    }

    pub(in crate::host) fn present_local(&mut self, changed: &ContextId) {
        self.present_ordered(Some(changed));
    }

    pub(in crate::host) fn fence_presentations(&mut self) -> Vec<ProviderCommand> {
        self.present_all();
        self.presented
            .iter()
            .map(|(context, presentation)| ProviderCommand {
                picture_budget: PictureBudget::default(),
                context: context.to_owned(),
                // clone: the fence returns its own copy of the current presentation.
                command: OutputCommand::Present(Box::new(presentation.clone())),
            })
            .collect()
    }

    fn present_ordered(&mut self, changed: Option<&ContextId>) {
        // clone: iteration order is kept while each presentation can enqueue a command.
        let ids: Vec<ContextId> = self.contexts.keys().cloned().collect();
        for id in &ids {
            self.present_scoped(id, changed);
        }
    }

    /// Sends `id`'s presentation when it changed. It counts as presented
    /// only once the command queue accepted it; a refused one is sent again
    /// at the next retry tick.
    pub(in crate::host) fn present(&mut self, id: &ContextId) {
        self.present_scoped(id, None);
    }

    fn present_scoped(&mut self, id: &ContextId, changed: Option<&ContextId>) {
        let Some(context) = self.contexts.get(id) else {
            return;
        };
        if !context.visible {
            return;
        }
        // Pending snapshots and running countdowns can change another face.
        // A refused command is still owed and can be admitted on this pass.
        if changed.is_some_and(|changed| changed != id)
            && !self.retry_armed
            && context.memory.countdowns.is_empty()
            && !snapshot_pending(&self.controls)
            && !snapshot_pending(&self.host)
            && !snapshot_pending(&self.media)
        {
            return;
        }
        let slot = self.slot(id, context);
        if self.presented.get(id) == Some(&slot) {
            return;
        }
        // clone: the actor keeps what it sent to compare the next one.
        let command = OutputCommand::Present(Box::new(slot.clone()));
        if self.emit(id, command) {
            self.presented.insert(id.to_owned(), slot);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "slot presentation keeps the action-kind precedence in one ordered table"
    )]
    fn slot(&self, id: &ContextId, context: &Context) -> NativePresentation {
        let rows = self.services.rows();
        let host = self.services.snapshot();
        let report = context
            .memory
            .report
            .as_deref()
            .filter(|report| *report != outcome::READY || !is_container(context.kind));
        let top = View {
            kind: Some(context.kind),
            missing: false,
            external: false,
            settings: &context.settings,
            state: context.memory.state,
            owner: "",
            controller: context.controller,
            dial: context.controller == myxstream_actions::Controller::Encoder,
        };
        let feedback = feedback_of(context, &top, &rows, &host);
        let face_report = context.memory.face_failure.filter(|_| report.is_some());
        let mut presentation = NativePresentation {
            available: feedback.available,
            needs_setup: context.needs_setup(),
            target_unavailable: super::super::system::context_target_unavailable(
                context, &host, &rows,
            ),
            report: report.map(str::to_owned),
            failure_band: failure_band(context),
            readout_live: face_report.is_some_and(FaceFailure::readout_live),
            busy_presses: context.memory.busy_presses,
            ..NativePresentation::default()
        };
        // A key whose gesture actions break the Key Logic child rules runs
        // nothing; it says so.
        if let Some(issue) = context
            .logic_issue()
            .filter(|_| context.kind != ActionKind::KeyLogic)
        {
            presentation.available = false;
            presentation.state = context.initial_state;
            presentation.readout = Some(issue.text());
            presentation.diagnostic = issue.is_missing();
            self.state_defaults(context, &mut presentation);
            return presentation;
        }
        let held = held(context, &rows);
        // Key Logic is presented as its `single` child while that
        // child's feedback is available; the slot's report outranks it.
        if context.kind == ActionKind::KeyLogic
            && let Some(position) = context
                .children
                .iter()
                .position(|child| child.slot() == Some(ChildSlot::Single))
            && let Some(child) = context.children.get(position)
        {
            let view = View {
                kind: child.kind,
                missing: child.missing,
                external: child.external,
                settings: &child.settings,
                state: context
                    .memory
                    .child_state
                    .get(&child.id)
                    .copied()
                    .unwrap_or(0),
                owner: &child.id,
                controller: child.controller,
                dial: false,
            };
            let child_feedback = feedback_of(context, &view, &rows, &host);
            if child_feedback.available && context.logic_slot_issue(ChildSlot::Single).is_none() {
                presentation.available = true;
                presentation.state = presented_state(&view, &child_feedback, false);
                presentation.audio = audio(child.kind, &child_feedback, false);
                let face = self.face(
                    id,
                    context,
                    &view,
                    &child_feedback,
                    &host,
                    report.is_some_and(|value| value != outcome::READY),
                );
                if matches!(face, None | Some(NativeFace::GlyphKey { .. })) {
                    // The ordinary glyph uses the parent's default band,
                    // while a native child retains its existing face ownership.
                    self.state_defaults(context, &mut presentation);
                }
                presentation.face = face;
                let readout = report.map_or_else(
                    || plain_readout(&self.catalogue, &view, &child_feedback, false),
                    str::to_owned,
                );
                presentation.readout = own_readout(&child.settings, readout);
                presentation.readout_live |= report.is_none() && child_feedback.live;
                return presentation;
            }
        }
        let readout = match context.kind {
            kind if is_handler(kind) || is_system(kind) => {
                // clone: the readout is an owned text.
                report.map_or(feedback.status.clone(), str::to_owned)
            }
            ActionKind::DialBank | ActionKind::DialSelector => {
                let (readout, child) = self.composition(context, &rows, &host, &feedback);
                let selected_missing =
                    composition_child(context).is_some_and(|child| child.missing);
                presentation.child = child;
                presentation.dial = Some(DialPosition {
                    active_child: active(context),
                    children: context.composition_children().len(),
                });
                if context.kind == ActionKind::DialBank
                    && let Some(selected) = composition_child(context)
                {
                    let view = child_view(context, selected);
                    presentation.face = self.face(
                        id,
                        context,
                        &view,
                        &feedback,
                        &host,
                        report.is_some_and(|value| value != outcome::READY),
                    );
                    presentation.member_state = presentation.child.as_ref().map(|identity| {
                        let mut state = selected.state(
                            view.state,
                            identity.title.clone(), // clone: the fallback title outlives the borrowed identity.
                            identity.image.clone(), // clone: the fallback image outlives the borrowed identity.
                        );
                        if !matches!(
                            selected.kind,
                            Some(ActionKind::Clock | ActionKind::WorldClock)
                        ) {
                            state.title.text.clear();
                        }
                        if presentation.face.is_some()
                            && let Some(settings) = view.settings.face_settings()
                            && let Some(contract) =
                                crate::manifests::find_action(&self.catalogue, &selected.uuid)
                                    .and_then(|action| {
                                        action.face_contract(
                                            myxstream_actions::Controller::Encoder,
                                            settings,
                                        )
                                    })
                        {
                            state.background_colour = LegacyFaceField::for_control(
                                contract.controller,
                                true,
                                WheelFace::Card,
                            )
                            .background(state.background_colour, false);
                            if !contract.reads.contains(&FaceRead::Image) {
                                state.show_image = true;
                            }
                        }
                        state
                    });
                    presentation.audio = audio(selected.kind, &feedback, false);
                }
                if selected_missing {
                    readout
                } else {
                    report.map_or(readout, str::to_owned)
                }
            }
            // Key Logic never counts its children: an idle key reads its
            // `single` child's line as that action reads alone (an
            // unavailable child included), or nothing without one; an empty
            // or broken Key Logic reads its problem.
            ActionKind::KeyLogic if feedback.available => report.map_or_else(
                || {
                    context
                        .children
                        .iter()
                        .find(|child| child.slot() == Some(ChildSlot::Single))
                        .map_or_else(String::new, |child| {
                            let view = child_view(context, child);
                            let child_feedback = feedback_of(context, &view, &rows, &host);
                            plain_readout(&self.catalogue, &view, &child_feedback, false)
                        })
                },
                str::to_owned,
            ),
            ActionKind::DialTrigger
            | ActionKind::Sequence
            | ActionKind::Switch
            | ActionKind::Random
            | ActionKind::KeyLogic
            | ActionKind::Navigate
            // clone: the readout is an owned text.
            => report.map_or(feedback.status.clone(), str::to_owned),
            kind if is_audio(kind) => report.filter(|text| *text != outcome::READY).map_or_else(
                || plain_readout(&self.catalogue, &top, &feedback, held),
                str::to_owned,
            ),
            // clone: the readout is an owned text.
            _ => feedback.status.clone(),
        };
        if context.kind != ActionKind::DialBank {
            presentation.audio = audio(Some(context.kind), &feedback, held);
            presentation.face = self.face(
                id,
                context,
                &top,
                &feedback,
                &host,
                report.is_some_and(|value| value != outcome::READY),
            );
        }
        // The live child pictures: each child's own key face, as the same
        // action presents it on a key.
        let live_face = |child: &Child, _state: u16, dial: bool| {
            let mut view = child_view(context, child);
            view.dial = dial;
            let feedback = feedback_of(context, &view, &rows, &host);
            self.face(id, context, &view, &feedback, &host, false)
        };
        presentation.key_composition = key_composition(
            context,
            &CompositionSources {
                catalogue: &self.catalogue,
                rows: &rows,
                host: &host,
                face: &live_face,
                target_unavailable: &|_| false,
            },
        );
        presentation.state = self.top_state(context, &top, &feedback, held);
        presentation.readout = own_readout(&context.settings, readout);
        presentation.readout_live |= report.is_none()
            && (feedback.live
                || matches!(
                    context.kind,
                    ActionKind::AudioMute | ActionKind::AudioVolume
                ) && presentation.readout.is_some());
        presentation.diagnostic = missing_diagnostic(presentation.readout.as_deref());
        self.state_defaults(context, &mut presentation);
        presentation
    }

    /// The state a top-level context presents.
    fn top_state(
        &self,
        context: &Context,
        top: &View<'_>,
        feedback: &Feedback<'_>,
        held: bool,
    ) -> u16 {
        if context.kind == ActionKind::VirtualToggle {
            feedback.state.unwrap_or(1)
        } else if context.kind == ActionKind::Media && !top.dial {
            // clone: release the watch borrow before reading the snapshot.
            let media = Arc::clone(&self.media.borrow());
            media_state(media.as_ref())
        } else if is_handler(context.kind) || context.kind == ActionKind::Switch {
            context.memory.state
        } else if held {
            1
        } else if is_audio(context.kind) {
            presented_state(top, feedback, false)
        } else {
            context.initial_state
        }
    }

    /// Clamps the presented index to the action's effective state list and
    /// names that state's default image: the reference a new state is
    /// seeded with, which a state still showing it matches as a whole
    /// string. The bare glyph id
    /// of the state's manifest image is the one a provider glyph key
    /// replaces.
    fn state_defaults(&self, context: &Context, presentation: &mut NativePresentation) {
        // Invalid stored settings still present a clamped index, evaluated
        // over the schema defaults alone.
        let empty = Settings::default();
        let settings = context.settings.face_settings().unwrap_or(&empty);
        let Some(action) = crate::manifests::find_action(&self.catalogue, &context.uuid) else {
            return;
        };
        let states = action.effective_states(context.controller, settings);
        // An action whose state list depends on a setting presents only an
        // index of its effective list; any other keeps the index it chose,
        // which deckd clamps to the stored states.
        if action
            .extension
            .as_ref()
            .is_some_and(|extension| !extension.states.is_empty())
        {
            let last = u16::try_from(states.len().saturating_sub(1)).unwrap_or(u16::MAX);
            presentation.state = presentation.state.min(last);
        }
        let default = states
            .get(usize::from(presentation.state))
            .map(|state| state.image.as_str())
            .filter(|image| !image.is_empty());
        presentation.default_image = crate::manifests::seeded_images(
            &self.catalogue,
            &context.uuid,
            context.controller,
            settings,
        )
        .and_then(|images| {
            let index = usize::from(presentation.state).min(images.len().saturating_sub(1));
            images.into_iter().nth(index).flatten()
        });
        if let (Some(default), Some(NativeFace::GlyphKey { replaces, .. })) =
            (default, presentation.face.as_mut())
        {
            default.clone_into(replaces);
        }
    }

    /// A composition's segment: its readout and its child identity.
    fn composition(
        &self,
        context: &Context,
        rows: &ControlRows,
        host: &HostSnapshot,
        feedback: &Feedback<'_>,
    ) -> (String, Option<ChildIdentity>) {
        let Some(child) = composition_child(context) else {
            return (
                empty_container_readout(context.kind)
                    .unwrap_or_default()
                    .to_owned(),
                None,
            );
        };
        let count = context.composition_children().len();
        let view = child_view(context, child);
        let label = composition_label(&self.catalogue, child, rows, view.state);
        let identity = ChildIdentity {
            // clone: the presentation owns the external child's context id.
            context: child.external.then(|| child.id.clone()),
            title: label,
            image: child
                .face(
                    context
                        .memory
                        .child_state
                        .get(&child.id)
                        .copied()
                        .unwrap_or(0),
                )
                .to_owned(),
            position: DialPosition {
                active_child: active(context),
                children: count,
            },
        };
        let readout = if context.kind == ActionKind::DialSelector
            && !matches!(child.kind, Some(ActionKind::Clock | ActionKind::WorldClock))
        {
            wheel_readout(context, child, rows, host)
        } else if child.kind == Some(ActionKind::AudioVolume) {
            plain_readout(&self.catalogue, &view, feedback, false)
        } else if context.kind == ActionKind::DialSelector {
            feedback_of(context, &view, rows, host).status
        } else {
            feedback.status().to_owned()
        };
        (readout, Some(identity))
    }

    /// A control's dynamic face, as typed fields.
    fn face(
        &self,
        id: &ContextId,
        context: &Context,
        view: &View<'_>,
        feedback: &Feedback<'_>,
        host: &HostSnapshot,
        failed: bool,
    ) -> Option<NativeFace> {
        let kind = view.kind?;
        // An unconfigured Volume dial still draws its chosen face, dimmed,
        // asking for a channel.
        if view.dial
            && kind == ActionKind::AudioVolume
            && let Validity::Unconfigured(stored) = view.settings
        {
            return Some(unconfigured_volume_face(stored));
        }
        let settings = view.settings.face_settings()?;
        let deck = host.device(target_device(context.device.as_str(), settings));
        if !view.dial {
            // A failed audio press withdraws its key face, so the
            // generic overlay presents the report; a Multimedia key
            // keeps its option's glyph under the report.
            if failed && failure_withdraws_face(kind) {
                return None;
            }
            // clone: release the watch borrow before face construction.
            let media = Arc::clone(&self.media.borrow());
            if failed && kind == ActionKind::Media {
                return Some(media_report_face(settings, &media));
            }
            if let Some(face) = key_face(kind, settings, &self.services.rows(), host, &media) {
                return Some(face);
            }
        }
        match kind {
            ActionKind::PageGoto if !view.dial => {
                let page = settings.get("page").and_then(Value::as_str)?;
                let position = deck?.pages.iter().position(|candidate| candidate == page)?;
                Some(super::super::contained::page_number_face(
                    (position + 1).to_string(),
                ))
            }
            ActionKind::PageIndicator if !view.dial => deck?.page.map(|(position, _)| {
                super::super::contained::page_number_face(position.to_string())
            }),
            ActionKind::Timer => Some(timer_key_face(
                settings,
                self.countdown_remaining(id, view.owner)
                    .map_or_else(String::new, countdown_text),
            )),
            ActionKind::BrightnessDial => Some(level_dial_face(
                settings,
                deck.and_then(|deck| deck.brightness),
            )),
            ActionKind::Clock => {
                let timer = if view.dial
                    && let Some(deadline_unix_millis) = self.countdown_wall_deadline(id, view.owner)
                {
                    Some(ClockTimer {
                        deadline_unix_millis,
                    })
                } else {
                    None
                };
                let timer_done = timer.is_none() && self.clock_done(id, view.owner);
                Some(clock_face(settings, view.state, timer, timer_done))
            }
            ActionKind::WorldClock => Some(world_clock_face(settings, view.state, view.dial)),
            ActionKind::AudioVolume => {
                if !view.dial {
                    return None;
                }
                let row = feedback.row;
                let target = settings.get("target").and_then(Value::as_object);
                let appearance = target.and_then(|target| host.audio_target(target));
                let muted = row.and_then(|row| row.muted) == Some(true);
                // Dials only; a muted target reads 0; an
                // unavailable one shows no level.
                let level = if !feedback.available {
                    None
                } else if muted {
                    Some(0)
                } else if view.owner.is_empty() || context.kind == ActionKind::DialBank {
                    self.levels.step(id)
                } else {
                    None
                };
                let rows = self.services.rows();
                let name = target.and_then(|_| audio_target_name(appearance, row, &rows, host));
                Some(volume_face(
                    settings,
                    row,
                    name,
                    appearance,
                    feedback.available,
                    muted,
                    level,
                ))
            }
            ActionKind::Media if view.dial => {
                // clone: the face snapshot must outlive the short watch borrow.
                let media = Arc::clone(&self.media.borrow());
                let transient = (view.owner.is_empty() || context.kind == ActionKind::DialBank)
                    .then(|| context.memory.media_flash.as_ref().map(|(state, _)| *state))
                    .flatten();
                Some(multimedia_face(settings, &media, transient))
            }
            ActionKind::InfobarClock => Some(NativeFace::Infobar(infobar_face(settings))),
            _ => None,
        }
    }
}
