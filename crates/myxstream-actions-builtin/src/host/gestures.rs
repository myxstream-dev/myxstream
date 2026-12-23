//! Input edges to actions: ownership after the plugin check, Key
//! Logic and gesture actions, the momentary Mute,
//! dial compositions and container presses.
//!
//! - `timer_binding_tests`: Gesture timer binding comparison tests.
//! - `timer_binding`: Binding comparisons for preserving active timers.

use std::time::Duration;

use myxstream_actions::{
    ContextId, Controller, Error,
    events::{ContextBinding, InputEvent},
    provider::Consumed,
};
use myxstream_deck_model::containers::{ChildSlot, SwitchList, rotate_selection};
use serde_json::{Map, Value};

use super::{
    Actor, Edge, FACE_FAILURE_REPORT, Timer, Who,
    context::{Context, FaceFailure, Hold, Momentary, Validity},
    outcome::{self, HandlerResult},
    run::{is_audio, is_handler},
    sequence::{Plan, RunOptions, RunReadout},
    services::{ops, same_target},
};

use crate::manifests::ActionKind;
use myxstream_actions::presentation::{TRIGGER_FAILURE_TIMELINE, TRIGGER_SUCCESS_TIMELINE};

/// Key Logic's Hold and the momentary Mute threshold.
pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);
/// Held Volume keys repeat eight times per second after the long-press delay.
const VOLUME_REPEAT: Duration = Duration::from_millis(125);
/// Key Logic's double-press window.
pub const DOUBLE_PRESS: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
pub(super) enum FaceFailureSource {
    Action(Who),
    Run(Who),
    GestureRefusal,
}

fn repeating_volume(context: &Context) -> bool {
    context.kind == ActionKind::AudioVolume
        && context
            .settings
            .settings()
            .and_then(|settings| settings.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|action| matches!(action, "increase" | "decrease"))
}

fn uses_failure_band(kind: Option<ActionKind>, context: &Context) -> bool {
    kind.is_some_and(super::run::uses_failure_band)
        || (context.kind == ActionKind::KeyLogic
            && context.children.iter().any(|child| {
                child.slot() == Some(ChildSlot::Single) && child.kind == Some(ActionKind::AiUsage)
            }))
}

impl Actor {
    pub(super) async fn on_event(
        &mut self,
        id: &ContextId,
        event: InputEvent,
    ) -> Result<Consumed, Error> {
        if let InputEvent::WillAppear(binding) = event {
            let consumed = self.appear(id, &binding).await;
            self.changed(id);
            return consumed;
        }
        if let InputEvent::StoredContextsChanged(contexts) = event {
            self.retain_stored_path_observations(&contexts);
            self.synchronise_stored_contexts(&contexts).await;
            return Ok(Consumed::Yes);
        }
        if let InputEvent::SystemWake = event {
            let visible = self
                .contexts
                .iter()
                .filter(|(_, context)| context.visible)
                .map(|(id, _)| id.to_owned())
                .collect::<Vec<_>>();
            for context in &visible {
                self.probe_context_paths(context, true);
            }
            let timers = self
                .contexts
                .iter()
                .filter(|(_, context)| !context.visible)
                .flat_map(|(id, context)| {
                    context
                        .memory
                        .countdowns
                        .iter()
                        .filter(|(owner, _)| context.timer_owner(owner))
                        .map(move |(owner, countdown)| {
                            // clone: the queued wake owns its countdown identity.
                            (id.to_owned(), owner.clone(), countdown.token)
                        })
                })
                .collect::<Vec<_>>();
            for (context, owner, token) in timers {
                self.countdown_tick(&context, &owner, token);
            }
            return Ok(Consumed::Yes);
        }
        if let InputEvent::WillHide = event {
            return Ok(if self.hide(id).await {
                Consumed::Yes
            } else {
                Consumed::No
            });
        }
        if !self.contexts.contains_key(id) {
            return Ok(Consumed::No);
        }
        match event {
            InputEvent::WillDisappear => {
                self.forget_path_observations(id);
                self.disappear(id).await;
                self.resubscribe_levels();
                Ok(Consumed::Yes)
            }
            InputEvent::SettingsChanged(settings) => {
                self.fence(id).await;
                // The zones and validators are read while a context is borrowed.
                // clone: the shared zone catalogue.
                let zones = std::sync::Arc::clone(&self.services.zones);
                // clone: the shared validators.
                let validators = std::sync::Arc::clone(&self.validators);
                if let Some(context) = self.contexts.get_mut(id) {
                    context.settings = Validity::of(
                        &validators,
                        &context.uuid,
                        context.controller,
                        &settings,
                        &*zones,
                    );
                    context.memory.brightness_snapshot = None;
                    context.memory.brightness_feedback = None;
                }
                self.changed(id);
                Ok(Consumed::Yes)
            }
            InputEvent::KeyDown => self.key_down(id).await,
            InputEvent::KeyUp => self.key_up(id).await,
            InputEvent::DialDown => Ok(self.dial_down(id)),
            InputEvent::DialRotate { ticks, pressed } => {
                self.dial_rotate(id, i32::from(ticks), pressed).await
            }
            InputEvent::DialUp => self.dial_up(id).await,
            InputEvent::TouchTap { position } => self.touch(id, false, position).await,
            InputEvent::TouchLong { position } => self.touch(id, true, position).await,
            _ => Ok(Consumed::No),
        }
    }

    async fn appear(
        &mut self,
        id: &ContextId,
        binding: &ContextBinding,
    ) -> Result<Consumed, Error> {
        let previous = self.contexts.get(id);
        let switch_state = previous
            .filter(|context| context.kind == ActionKind::Switch)
            .map(|context| context.memory.state);
        let composition_selection = previous.and_then(|context| {
            matches!(
                context.kind,
                ActionKind::DialBank | ActionKind::DialSelector
            )
            .then(|| {
                let position = context.memory.active_child;
                let child_id = context
                    .composition_children()
                    .get(position)
                    .map(|child| child.id.clone()); // clone: selection identity survives replacement of the old context.
                (context.kind, position, child_id)
            })
        });
        let same_binding = previous
            .is_some_and(|context| timer_binding_equal(&self.catalogue, &context.binding, binding));
        let retained_memory = if same_binding {
            if previous.is_some_and(|context| context.visible) {
                self.hide(id).await;
            }
            self.contexts.remove(id).map(|context| context.memory)
        } else {
            None
        };
        if self.contexts.contains_key(id) {
            self.disappear(id).await;
        }
        let Some(mut context) = Context::new(
            binding,
            &self.catalogue,
            &self.validators,
            &*self.services.zones,
        ) else {
            return Err(Error::Provider(String::from(outcome::UNSUPPORTED)));
        };
        // A Switch redeployed under the same control id keeps the list its
        // next press runs, unless both of its lists are now empty.
        if context.kind == ActionKind::Switch
            && !context.children.is_empty()
            && let Some(state) = switch_state
        {
            context.memory.state = state.min(1);
        }
        // A Wheel or Stack redeployed under the same control id keeps the
        // selected child by persisted child id. If that child was removed,
        // the child now at its former position wins, else the new last child.
        if let Some((kind, position, child_id)) = composition_selection
            && context.kind == kind
        {
            let children = context.composition_children();
            context.memory.active_child = child_id
                .as_deref()
                .and_then(|selected| children.iter().position(|child| child.id == selected))
                .unwrap_or_else(|| position.min(children.len().saturating_sub(1)));
        }
        if let Some(memory) = retained_memory {
            context.memory.countdowns = memory.countdowns;
            context.memory.pending_timer_sound = memory.pending_timer_sound;
        }
        let brightness_target = context
            .settings
            .settings()
            .map_or(context.device.as_str(), |settings| {
                super::target_device(context.device.as_str(), settings)
            });
        context.memory.brightness_snapshot = self
            .services
            .snapshot()
            .device(brightness_target)
            .map(|device| (device.brightness, device.display));
        self.contexts.insert(id.to_owned(), context);
        self.set_timer_countdowns_visible(id, true);
        Ok(Consumed::Yes)
    }

    /// A context appeared or its settings changed: its path is probed and
    /// its live level subscribed as it needs.
    fn changed(&mut self, id: &ContextId) {
        self.probe_context_paths(id, false);
        self.resubscribe_levels();
    }

    async fn disappear(&mut self, id: &ContextId) {
        self.fence(id).await;
        self.contexts.remove(id);
        self.presented.remove(id);
    }

    /// Hides a still-stored context, fencing every ordinary runtime value
    /// while retaining only Timer work and an in-flight Timer sound.
    async fn hide(&mut self, id: &ContextId) -> bool {
        let Some(context) = self.contexts.get(id) else {
            return false;
        };
        if !context.visible {
            return true;
        }
        let timer_owners = context
            .memory
            .countdowns
            .keys()
            .filter(|owner| context.timer_owner(owner))
            .cloned() // clone: retained countdown keys outlive the context borrow.
            .collect::<std::collections::HashSet<_>>();
        let Some(context) = self.contexts.get_mut(id) else {
            return false;
        };
        let memory = std::mem::take(&mut context.memory);
        if let Some(run) = memory.run {
            run.abort.abort();
        }
        let mut countdowns = std::collections::HashMap::new();
        for (owner, countdown) in memory.countdowns {
            if timer_owners.contains(&owner) {
                countdowns.insert(owner, countdown);
            } else {
                countdown.ticker.abort();
            }
        }
        let hold = match memory.momentary {
            Momentary::Held(hold) => Some(hold),
            Momentary::Idle | Momentary::Pending { .. } => None,
        };
        context.visible = false;
        context.memory = super::context::Memory {
            countdowns,
            pending_timer_sound: memory.pending_timer_sound,
            ..super::context::Memory::default()
        };
        self.presented.remove(id);
        if let Some(hold) = hold {
            self.release_hold(id, hold).await;
        }
        self.set_timer_countdowns_visible(id, false);
        self.cleanup_hidden_context(id);
        true
    }

    /// Cancels retained Timer work as soon as its exact stored binding is
    /// edited, moved, replaced or deleted.
    async fn synchronise_stored_contexts(
        &mut self,
        stored: &[myxstream_actions::events::StoredContextBinding],
    ) {
        let stale = self
            .contexts
            .iter()
            .filter(|(id, context)| {
                let timer_context = context.kind == ActionKind::Timer
                    || context
                        .children
                        .iter()
                        .chain(context.bank.iter())
                        .chain(context.double_press.iter())
                        .chain(context.hold.iter())
                        .any(|child| child.kind == Some(ActionKind::Timer));
                !context.visible
                    && timer_context
                    && stored.iter().all(|candidate| {
                        candidate.context.as_str() != id.as_str()
                            || !timer_binding_equal(
                                &self.catalogue,
                                &candidate.binding,
                                &context.binding,
                            )
                    })
            })
            .map(|(id, _)| id.to_owned())
            .collect::<Vec<_>>();
        for id in stale {
            self.disappear(&id).await;
        }
    }

    /// A changed or retired assignment: runs and
    /// timers stop, runtime memory resets, a held momentary Mute restores.
    pub(super) async fn fence(&mut self, id: &ContextId) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        // The selection resets to 0 on any redeploy.
        let memory = std::mem::take(&mut context.memory);
        if let Some(run) = memory.run {
            run.abort.abort();
            // A run stopped under a slot that stays says so; a retired slot
            // is removed anyway.
            context.memory.report = Some(String::from(outcome::CANCELLED));
        }
        for countdown in memory.countdowns.into_values() {
            countdown.ticker.abort();
        }
        if let Momentary::Held(hold) = memory.momentary {
            self.release_hold(id, hold).await;
        }
    }

    async fn key_down(&mut self, id: &ContextId) -> Result<Consumed, Error> {
        let Some(context) = self.contexts.get_mut(id) else {
            return Ok(Consumed::No);
        };
        if (is_audio(context.kind) && context.memory.audio_failure.take().is_some())
            || context.memory.face_failure.take().is_some()
        {
            context.memory.report = None;
        }
        if context.memory.key_down {
            return Ok(Consumed::Yes);
        }
        context.memory.key_down = true;
        if context.has_logic() {
            self.logic_press(id);
            return Ok(Consumed::Yes);
        }
        match context.kind {
            ActionKind::Sequence | ActionKind::Switch | ActionKind::Random => {
                self.press_container(id);
            }
            // Passive information keys: no press action, no report.
            ActionKind::SystemInfo | ActionKind::PageIndicator => {}
            ActionKind::AudioMute if momentary_target(context).is_some() => {
                let target = momentary_target(context).unwrap_or_default();
                let (token, _) = self.schedule(id, LONG_PRESS, Timer::Momentary);
                if let Some(context) = self.contexts.get_mut(id) {
                    context.memory.momentary = Momentary::Pending { token, target };
                }
            }
            ActionKind::AudioVolume if repeating_volume(context) => {
                let (token, _) = self.schedule(id, LONG_PRESS, Timer::VolumeRepeat);
                if let Some(context) = self.contexts.get_mut(id) {
                    context.memory.volume_repeat = Some(token);
                }
                self.dispatch(id, Who::Top, Edge::Down).await;
            }
            _ => self.dispatch(id, Who::Top, Edge::Down).await,
        }
        Ok(Consumed::Yes)
    }

    async fn key_up(&mut self, id: &ContextId) -> Result<Consumed, Error> {
        let Some(context) = self.contexts.get_mut(id) else {
            return Ok(Consumed::No);
        };
        if !context.memory.key_down {
            return Ok(Consumed::No);
        }
        context.memory.key_down = false;
        context.memory.volume_repeat = None;
        if context.has_logic() {
            self.logic_release(id);
            return Ok(Consumed::Yes);
        }
        match std::mem::take(&mut context.memory.momentary) {
            Momentary::Pending { target, .. } => {
                // Released before the threshold: a tap toggles.
                let result = self
                    .audio(ops::audio::TOGGLE_MUTE, target_arguments(&target))
                    .await
                    .map(|_| Some(outcome::Outcome::report(outcome::READY)));
                self.apply(id, Who::Top, result);
            }
            Momentary::Held(hold) => self.release_hold(id, hold).await,
            Momentary::Idle => {
                if is_handler(context.kind) {
                    self.dispatch(id, Who::Top, Edge::Up).await;
                }
            }
        }
        Ok(Consumed::Yes)
    }

    fn dial_down(&mut self, id: &ContextId) -> Consumed {
        match self.contexts.get_mut(id) {
            Some(context) => {
                context.memory.dial = Some(false);
                Consumed::Yes
            }
            None => Consumed::No,
        }
    }

    async fn dial_rotate(
        &mut self,
        id: &ContextId,
        ticks: i32,
        pressed: bool,
    ) -> Result<Consumed, Error> {
        let Some(context) = self.contexts.get_mut(id) else {
            return Ok(Consumed::No);
        };
        if ticks == 0 {
            return Ok(Consumed::No);
        }
        let fine = context.memory.dial.is_some() || pressed;
        if context.memory.dial.is_some() {
            // A turn consumes the push: its release must not also act.
            context.memory.dial = Some(true);
        }
        let edge = Edge::Rotate { ticks, fine };
        match context.kind {
            ActionKind::DialBank => {
                if let Some(who) = self.selected(id) {
                    self.dispatch(id, who, edge).await;
                }
            }
            // One key press per rotation event, in its direction.
            ActionKind::DialTrigger => {
                let slot = if ticks > 0 {
                    ChildSlot::RotateCw
                } else {
                    ChildSlot::RotateCcw
                };
                self.trigger(id, slot).await;
            }
            // ±1 per event, never per tick, and nothing is dispatched.
            ActionKind::DialSelector => self.cycle(id, ticks.signum()),
            _ => self.dispatch(id, Who::Top, edge).await,
        }
        Ok(Consumed::Yes)
    }

    async fn dial_up(&mut self, id: &ContextId) -> Result<Consumed, Error> {
        let Some(context) = self.contexts.get_mut(id) else {
            return Ok(Consumed::No);
        };
        let Some(consumed) = context.memory.dial.take() else {
            return Ok(Consumed::No);
        };
        if consumed {
            return Ok(Consumed::Yes);
        }
        self.push(id).await;
        Ok(Consumed::Yes)
    }

    /// An unconsumed dial push (the dial's alt press), or a tap on an Action
    /// Wheel's segment.
    async fn push(&mut self, id: &ContextId) {
        let Some(kind) = self.contexts.get(id).map(|context| context.kind) else {
            return;
        };
        match kind {
            // A bank's push cycles; its children's own pushes are unreachable.
            ActionKind::DialBank => self.cycle(id, 1),
            ActionKind::DialTrigger => self.trigger(id, ChildSlot::Press).await,
            ActionKind::DialSelector => {
                if let Some(who) = self.selected(id) {
                    self.press_child(id, who).await;
                }
            }
            // The Volume and Multimedia dials declare no alt press: it does
            // nothing and reports nothing.
            ActionKind::AudioVolume | ActionKind::Media => {}
            _ => self.dispatch(id, Who::Top, Edge::Push).await,
        }
    }

    async fn touch(
        &mut self,
        id: &ContextId,
        hold: bool,
        position: myxstream_actions::events::TouchPoint,
    ) -> Result<Consumed, Error> {
        let Some(context) = self.contexts.get_mut(id) else {
            return Ok(Consumed::No);
        };
        let kind = context.kind;
        if is_handler(kind) {
            let edge = if hold {
                Edge::TouchHold { position }
            } else {
                Edge::Touch { position }
            };
            self.dispatch(id, Who::Top, edge).await;
            return Ok(Consumed::Yes);
        }
        if hold {
            return Ok(Consumed::No);
        }
        // A tap is the Volume dial's key press.
        if kind == ActionKind::AudioVolume && context.controller == Controller::Encoder {
            self.dispatch(id, Who::Top, Edge::Touch { position }).await;
            return Ok(Consumed::Yes);
        }
        // Otherwise only a composition takes a tap.
        if !matches!(
            kind,
            ActionKind::DialBank | ActionKind::DialSelector | ActionKind::DialTrigger
        ) {
            return Ok(Consumed::No);
        }
        if context.memory.dial.is_some() {
            // The tap spends a push that is physically down, as a turn does.
            context.memory.dial = Some(true);
        }
        if kind == ActionKind::DialBank {
            // A Dial Stack's tap is its active member's own touch, the
            // member's key press.
            if let Some(who) = self.selected(id) {
                self.dispatch(id, who, Edge::Touch { position }).await;
            }
        } else if kind == ActionKind::DialSelector {
            self.push(id).await;
        } else {
            // A Trigger tap is the same primary gesture as its push.
            self.trigger(id, ChildSlot::Press).await;
        }
        Ok(Consumed::Yes)
    }

    /// Runs one edge on the control `who` names and reports its outcome on
    /// the context's slot (a composition child's slot is its parent's).
    pub(super) async fn dispatch(&mut self, id: &ContextId, who: Who, edge: Edge) {
        let result = self.run_action(id, who, edge).await;
        self.apply(id, who, result);
    }

    /// One press of a composition's key child: down, then up.
    async fn press_child(&mut self, id: &ContextId, who: Who) {
        for edge in [Edge::Down, Edge::Up] {
            let result = self.run_action(id, who, edge).await;
            let failed = result.is_err();
            self.apply(id, who, result);
            if failed {
                return;
            }
        }
    }

    /// Applies a handler result: the child's or slot's state, then the
    /// slot's report.
    pub(super) fn apply(&mut self, id: &ContextId, who: Who, result: HandlerResult) {
        match result {
            Err(text) => {
                // clone: transient audio memory and the generic report are alternative owners.
                if !self.arm_audio_failure(id, who, text.clone())
                    && let Some(context) = self.contexts.get_mut(id)
                {
                    context.memory.report = Some(text);
                    self.arm_face_failure(id, FaceFailureSource::Action(who));
                }
                if let Some(context) = self.contexts.get_mut(id) {
                    context.memory.report_failed = true;
                }
            }
            Ok(None) => {}
            Ok(Some(outcome)) => {
                let Some(context) = self.contexts.get_mut(id) else {
                    return;
                };
                if let Some(state) = outcome.state {
                    // clone: the child id keys its own state.
                    match child_of(context, who).map(|child| child.id.clone()) {
                        Some(child) => {
                            context.memory.child_state.insert(child, state);
                        }
                        None => context.memory.state = state,
                    }
                }
                context.memory.audio_failure = None;
                context.memory.face_failure = None;
                context.memory.report = outcome.status;
                context.memory.report_failed = false;
            }
        }
    }

    /// Applies the failure band to the failed action and the face the key shows.
    /// Run reports keep their own lifetime when no band applies.
    pub(super) fn arm_face_failure(&mut self, id: &ContextId, source: FaceFailureSource) {
        let Some(context) = self.contexts.get(id) else {
            return;
        };
        let kind = match source {
            FaceFailureSource::Action(who) | FaceFailureSource::Run(who) => {
                child_of(context, who).map_or(Some(context.kind), |child| child.kind)
            }
            FaceFailureSource::GestureRefusal => None,
        };
        let band = uses_failure_band(kind, context);
        let overlay =
            matches!(source, FaceFailureSource::Action(_)) && kind == Some(ActionKind::Media);
        if !band && !overlay {
            return;
        }
        let (token, _) = self.schedule(id, FACE_FAILURE_REPORT, Timer::FaceFailure);
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.face_failure = Some(if band {
                FaceFailure::FailureBand(token)
            } else {
                FaceFailure::Overlay(token)
            });
        }
    }

    /// Bounds a successful one-shot report without changing how its action
    /// face is composed while the report is visible.
    pub(super) fn arm_report_expiry(&mut self, id: &ContextId) {
        let (token, _) = self.schedule(id, FACE_FAILURE_REPORT, Timer::FaceFailure);
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.face_failure = Some(FaceFailure::OneShot(token));
        }
    }

    /// Records an audio failure against the target row it temporarily
    /// outranks and arms the bounded diagnostic readout.
    fn arm_audio_failure(&mut self, id: &ContextId, who: Who, text: String) -> bool {
        let Some(target) = self.contexts.get(id).and_then(|context| {
            let (kind, validity) = child_of(context, who)
                .map_or((Some(context.kind), &context.settings), |child| {
                    (child.kind, &child.settings)
                });
            kind.filter(|kind| is_audio(*kind))?;
            validity
                .settings()?
                .get("target")
                .and_then(Value::as_object)
                .cloned()
        }) else {
            return false;
        };
        let rows = self.services.rows();
        let observed = rows.row(&target).cloned();
        let connected = rows.connected;
        let (token, _) = self.schedule(id, FACE_FAILURE_REPORT, Timer::AudioFailure);
        let Some(context) = self.contexts.get_mut(id) else {
            return false;
        };
        context.memory.report = Some(text);
        context.memory.audio_failure = Some(super::context::AudioFailure {
            token,
            target,
            observed,
            connected,
        });
        true
    }

    /// The composition child this slot is on, resetting a stale selection
    /// "Unsupported action" when there is none.
    fn selected(&mut self, id: &ContextId) -> Option<Who> {
        let context = self.contexts.get_mut(id)?;
        let count = context.composition_children().len();
        if count == 0 {
            context.memory.report = None;
            return None;
        }
        if context.memory.active_child >= count {
            context.memory.active_child = 0;
        }
        let index = context.memory.active_child;
        Some(
            if context.kind == ActionKind::DialBank && !context.bank.is_empty() {
                Who::Bank(index)
            } else {
                Who::Child(index)
            },
        )
    }

    /// Moves a composition's selection, wrapping; nothing is dispatched.
    fn cycle(&mut self, id: &ContextId, step: i32) {
        let resubscribe = {
            let Some(context) = self.contexts.get_mut(id) else {
                return;
            };
            let count = context.composition_children().len();
            if count == 0 {
                context.memory.report = None;
                return;
            }
            let selected = if context.memory.active_child < count {
                context.memory.active_child
            } else {
                0
            };
            let leaving_missing = context
                .composition_children()
                .get(selected)
                .is_some_and(|child| child.missing);
            context.memory.active_child =
                rotate_selection(context.memory.active_child, step, count);
            if leaving_missing && context.memory.report.as_deref() == Some(outcome::UNSUPPORTED) {
                context.memory.report = None;
            }
            context.kind == ActionKind::DialBank
        };
        if resubscribe {
            self.resubscribe_levels();
        }
    }

    /// An Action Trigger gesture: press the child in `slot`, if any.
    async fn trigger(&mut self, id: &ContextId, slot: ChildSlot) {
        let (position, issue) = {
            let Some(context) = self.contexts.get_mut(id) else {
                return;
            };
            let position = context
                .children
                .iter()
                .position(|child| child.slot() == Some(slot));
            let issue = context.trigger_slot_issue(slot);
            if let Some(issue) = issue {
                context.memory.report = Some(issue.text());
                context.memory.report_failed = true;
            } else {
                context.memory.report = None;
                context.memory.report_failed = false;
            }
            (position, issue)
        };
        if issue.is_some() {
            self.start_trigger_feedback(id, trigger_slot_index(slot), true);
            return;
        }
        if let Some(position) = position {
            self.press_child(id, Who::Child(position)).await;
            let failed = self
                .contexts
                .get(id)
                .is_some_and(|context| context.memory.report_failed);
            self.start_trigger_feedback(id, trigger_slot_index(slot), failed);
        }
    }

    fn logic_press(&mut self, id: &ContextId) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        if context.memory.logic.single_token.take().is_some() {
            // The second press inside the window: Double runs on release.
            context.memory.logic.double_armed = true;
            return;
        }
        if logic_child(context, ChildSlot::Hold).is_some() {
            let (token, _) = self.schedule(id, LONG_PRESS, Timer::LogicHold);
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.logic.hold_token = Some(token);
            }
        }
    }

    fn logic_release(&mut self, id: &ContextId) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        let logic = &mut context.memory.logic;
        logic.hold_token = None;
        if logic.hold_fired {
            logic.hold_fired = false;
            return;
        }
        if logic.double_armed {
            logic.double_armed = false;
            self.run_logic_slot(id, ChildSlot::Double);
            return;
        }
        if logic_child(context, ChildSlot::Double).is_some() {
            let (token, _) = self.schedule(id, DOUBLE_PRESS, Timer::LogicSingle);
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.logic.single_token = Some(token);
            }
        } else {
            self.run_logic_slot(id, ChildSlot::Single);
        }
    }

    /// Runs the Key Logic child in `slot` quietly, if the key has one. Only
    /// that slot participates in preflight.
    fn run_logic_slot(&mut self, id: &ContextId, slot: ChildSlot) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        let issue = if context.kind == ActionKind::KeyLogic {
            context.logic_slot_issue(slot)
        } else {
            context.logic_issue()
        };
        if let Some(issue) = issue {
            context.memory.report = Some(issue.text());
            context.memory.report_failed = true;
            self.arm_face_failure(id, FaceFailureSource::GestureRefusal);
            return;
        }
        context.memory.report = None;
        context.memory.report_failed = false;
        let Some(who) = logic_child(context, slot) else {
            return;
        };
        self.start_run(id, &[who], RunOptions::container(true));
    }

    pub(super) async fn on_timer(&mut self, id: &ContextId, token: u64, timer: Timer) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        match timer {
            Timer::AudioFailure => {
                if context
                    .memory
                    .audio_failure
                    .as_ref()
                    .is_some_and(|failure| failure.token == token)
                {
                    context.memory.audio_failure = None;
                    context.memory.report = None;
                }
            }
            Timer::LogicHold => {
                if context.memory.logic.hold_token == Some(token) {
                    context.memory.logic.hold_token = None;
                    if context.memory.key_down {
                        context.memory.logic.hold_fired = true;
                        self.run_logic_slot(id, ChildSlot::Hold);
                    }
                }
            }
            Timer::LogicSingle => {
                if context.memory.logic.single_token == Some(token) {
                    context.memory.logic.single_token = None;
                    self.run_logic_slot(id, ChildSlot::Single);
                }
            }
            Timer::Momentary => self.momentary_threshold(id, token).await,
            Timer::VolumeRepeat => self.volume_repeat(id, token).await,
            Timer::FaceFailure => {
                if let Some(failure) = context.memory.face_failure
                    && failure.token() == token
                {
                    context.memory.face_failure = None;
                    context.memory.report = None;
                }
            }
            Timer::MediaFlash => {
                if context
                    .memory
                    .media_flash
                    .as_ref()
                    .is_some_and(|(_, armed)| *armed == token)
                {
                    context.memory.media_flash = None;
                }
            }
            Timer::BrightnessFeedback => {
                if context
                    .memory
                    .brightness_feedback
                    .is_some_and(|(_, armed)| armed == token)
                {
                    context.memory.brightness_feedback = None;
                }
            }
            Timer::ContainerComplete => {
                if context.memory.completion_token == Some(token) {
                    context.memory.completion_token = None;
                    context.memory.report = None;
                }
            }
            Timer::Countdown { owner } => self.countdown_tick(id, &owner, token),
            Timer::ClockDone { owner } => self.clear_clock_done(id, &owner, Some(token)),
            Timer::TriggerFeedback { generation, frame } => {
                // The sequence keeps the outcome it started with, so a later
                // report cannot switch the device to the other timeline.
                if context.memory.trigger_feedback_generation == generation
                    && let Some(started) = context.memory.trigger_feedback
                {
                    context.memory.trigger_feedback =
                        trigger_feedback_frame(started.slot, started.failed, generation, frame);
                }
            }
        }
    }

    async fn volume_repeat(&mut self, id: &ContextId, token: u64) {
        let active = self.contexts.get(id).is_some_and(|context| {
            context.memory.key_down
                && context.memory.volume_repeat == Some(token)
                && repeating_volume(context)
        });
        if !active {
            return;
        }
        let (next, _) = self.schedule(id, VOLUME_REPEAT, Timer::VolumeRepeat);
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.volume_repeat = Some(next);
        }
        self.dispatch(id, Who::Top, Edge::Down).await;
    }

    /// A momentary Mute still down at 0.5 s: record what to restore, then
    /// mute.
    async fn momentary_threshold(&mut self, id: &ContextId, token: u64) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        let Momentary::Pending {
            token: armed,
            target,
        } = &context.memory.momentary
        else {
            return;
        };
        if *armed != token || !context.memory.key_down {
            return;
        }
        let target = target.to_owned();
        if self.testing_audio_target(&target) {
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.momentary = Momentary::Idle;
            }
            return;
        }
        let rows = self.services.rows();
        if !rows.connected {
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.momentary = Momentary::Idle;
            }
            self.arm_audio_failure(
                id,
                Who::Top,
                super::services::disconnected_text(&rows.error),
            );
            return;
        }
        // Another hold of the same target already recorded the value.
        let (restore, from_rows) = self.holds_of(&target, Some(id)).first().map_or_else(
            || {
                (
                    rows.row(&target).and_then(|row| row.muted) == Some(true),
                    true,
                )
            },
            |hold| (hold.restore, hold.from_rows),
        );
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.momentary = Momentary::Held(Hold {
                // clone: the hold keeps its target while the call takes one.
                target: target.clone(),
                restore,
                from_rows,
                settled: false,
            });
        }
        let mut arguments = target_arguments(&target);
        arguments.insert("muted".into(), Value::Bool(true));
        let result = self.audio(ops::audio::SET_MUTE, arguments).await;
        if let Ok(reply) = &result
            && let Some(previous) = reply.get("previousMuted").and_then(Value::as_bool)
            && from_rows
        {
            // The reply names what the press overwrote: correct every hold
            // of this target that could only guess it from the rows.
            for context in self.contexts.values_mut() {
                if let Momentary::Held(hold) = &mut context.memory.momentary
                    && hold.from_rows
                    && same_target(&hold.target, &target)
                {
                    hold.restore = previous;
                    hold.from_rows = false;
                }
            }
        }
        if let Some(context) = self.contexts.get_mut(id)
            && let Momentary::Held(hold) = &mut context.memory.momentary
            && same_target(&hold.target, &target)
        {
            hold.settled = true;
        }
        match result {
            Ok(_) => {
                if let Some(context) = self.contexts.get_mut(id) {
                    context.memory.audio_failure = None;
                    context.memory.report = Some(String::from(outcome::READY));
                }
            }
            Err(text) => {
                self.arm_audio_failure(id, Who::Top, text);
            }
        }
    }

    /// Releases one hold: the last hold of a target restores it.
    async fn release_hold(&mut self, id: &ContextId, hold: Hold) {
        if !self.holds_of(&hold.target, Some(id)).is_empty() {
            return;
        }
        let mut arguments = target_arguments(&hold.target);
        arguments.insert("muted".into(), Value::Bool(hold.restore));
        let result = self.audio(ops::audio::SET_MUTE, arguments).await;
        match result {
            Ok(_) => {
                if let Some(context) = self.contexts.get_mut(id) {
                    context.memory.audio_failure = None;
                    context.memory.report = Some(String::from(outcome::READY));
                }
            }
            Err(_) => {
                self.arm_audio_failure(id, Who::Top, String::from(outcome::RESTORE_FAILED));
            }
        }
    }

    /// Every hold of `target` except `except`'s.
    pub(super) fn holds_of(
        &self,
        target: &myxstream_actions::Settings,
        except: Option<&ContextId>,
    ) -> Vec<Hold> {
        self.contexts
            .iter()
            .filter(|(id, _)| Some(*id) != except)
            .filter_map(|(_, context)| match &context.memory.momentary {
                Momentary::Held(hold) if same_target(&hold.target, target) => Some(hold.to_owned()),
                _ => None,
            })
            .collect()
    }

    /// A key container press.
    fn press_container(&mut self, id: &ContextId) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        if let Some(issue) = context.key_container_issue() {
            context.memory.completion_token = None;
            context.memory.report = Some(issue.text());
            return;
        }
        let options = match (&context.settings, context.kind) {
            (Validity::Valid(settings), ActionKind::Sequence) => RunOptions::sequence(settings),
            (Validity::Valid(_), _) => RunOptions::container(context.kind == ActionKind::Random),
            _ => {
                context.memory.report = Some(String::from(outcome::INVALID_SEQUENCE));
                return;
            }
        };
        context.memory.completion_token = None;
        if context.children.is_empty() {
            context.memory.report = None;
            return;
        }
        // A running container owns every press, even when a Switch currently
        // points at its empty list. The idle empty
        // list still flips below without starting a run.
        if context.memory.run.is_some() {
            self.start_run(id, &[], options);
            return;
        }
        // `key_container_issue` is an all-children preflight:
        // no step is selected until every child is runnable.
        let (steps, random_pick, switch_state): (Vec<Who>, Option<usize>, Option<u16>) =
            match context.kind {
                ActionKind::Switch => {
                    // Run the list the key shows, then show the other.
                    let state = context.memory.state.min(1);
                    let list = if state == 0 {
                        SwitchList::First
                    } else {
                        SwitchList::Second
                    };
                    let steps = context
                        .children
                        .iter()
                        .enumerate()
                        .filter(|(_, child)| child.list() == list)
                        .map(|(index, _)| Who::Child(index))
                        .collect();
                    (steps, None, Some(1 - state))
                }
                ActionKind::Random => {
                    let count = context.children.len();
                    let pick = match context
                        .memory
                        .last_random_child
                        .filter(|pick| *pick < count)
                    {
                        Some(previous) if count > 1 => {
                            let candidate = self.services.random.below(count - 1);
                            if candidate >= previous {
                                candidate + 1
                            } else {
                                candidate
                            }
                        }
                        _ => self.services.random.below(count),
                    };
                    (vec![Who::Child(pick)], Some(pick), None)
                }
                _ => (
                    (0..context.children.len()).map(Who::Child).collect(),
                    None,
                    None,
                ),
            };
        if steps.is_empty() {
            if let Some(state) = switch_state {
                context.memory.state = state;
            }
            context.memory.report = None;
            return;
        }
        if self.start_run(id, &steps, options)
            && let Some(context) = self.contexts.get_mut(id)
        {
            if let Some(state) = switch_state {
                context.memory.state = state;
            }
            if let Some(pick) = random_pick {
                context.memory.last_random_child = Some(pick);
            }
        }
    }

    /// Starts a container run, or answers a second press.
    pub(super) fn start_run(&mut self, id: &ContextId, steps: &[Who], options: RunOptions) -> bool {
        let Some(context) = self.contexts.get_mut(id) else {
            return false;
        };
        context.memory.completion_token = None;
        if let Some(running) = &context.memory.run {
            if options.ignore_second {
                if matches!(
                    context.kind,
                    ActionKind::Sequence
                        | ActionKind::Switch
                        | ActionKind::Random
                        | ActionKind::KeyLogic
                ) {
                    context.memory.busy_presses = context.memory.busy_presses.saturating_add(1);
                }
                context.memory.report = Some(String::from(outcome::ALREADY_RUNNING));
            } else {
                running.abort.abort();
                context.memory.run = None;
                context.memory.report = Some(String::from(outcome::CANCELLED));
            }
            return false;
        }
        let plan = Plan::new(context, steps, options);
        let run = self.token();
        // clone: the run task sends its steps and reports back to the actor.
        let inbox = self.inbox.clone();
        // clone: the run makes its steps' audio requests itself.
        let services = self.services.clone();
        let task = super::sequence::run(services, inbox, id.to_owned(), run, plan);
        let abort = self.tasks.spawn(task);
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.run = Some(super::context::Run { id: run, abort });
        }
        true
    }

    /// One step of a run: decided here, without waiting; an audio step is
    /// handed back for the run to perform (Q2: a running Multi Action never
    /// blocks other controls).
    pub(super) fn on_step(
        &mut self,
        id: &ContextId,
        run: u64,
        step: super::StepRequest,
    ) -> super::StepReply {
        let current = self
            .contexts
            .get(id)
            .and_then(|context| context.memory.run.as_ref())
            .is_some_and(|running| running.id == run);
        if !current {
            return super::StepReply::Stale;
        }
        match step {
            super::StepRequest::Edge { who, edge } => {
                // A run performs its own writes and awaits them.
                self.run_writes = Some(Vec::new());
                let planned = self.plan(id, who, edge);
                let captured = self.run_writes.take().unwrap_or_default();
                if let Some(write) = captured.into_iter().next() {
                    return super::StepReply::Write(write);
                }
                let result = match planned {
                    super::run::Planned::Done(result) => result,
                    super::run::Planned::Audio {
                        operation,
                        arguments,
                        ready: _,
                    } => {
                        return super::StepReply::Audio {
                            operation,
                            arguments,
                        };
                    }
                };
                if let Ok(Some(outcome)) = &result {
                    if outcome.status.as_deref() == Some(outcome::CONFIGURE_ACTION) {
                        return super::StepReply::Done(Err(String::from(
                            outcome::CONFIGURE_ACTION,
                        )));
                    }
                    if let (Some(state), Some(context)) = (outcome.state, self.contexts.get_mut(id))
                        // clone: the child id keys its own state.
                        && let Some(child) = child_of(context, who).map(|child| child.id.clone())
                    {
                        context.memory.child_state.insert(child, state);
                    }
                }
                super::StepReply::Done(result)
            }
            super::StepRequest::Condition { who } => {
                super::StepReply::Condition(self.condition(id, who))
            }
        }
    }

    pub(super) fn on_run_report(
        &mut self,
        id: &ContextId,
        run: u64,
        report: Option<RunReadout>,
        failed_who: Option<Who>,
        last: bool,
        complete: bool,
    ) {
        let (expires, failed, one_shot) = {
            let Some(context) = self.contexts.get_mut(id) else {
                return;
            };
            if context
                .memory
                .run
                .as_ref()
                .is_some_and(|running| running.id == run)
            {
                let (report, one_shot) = match report {
                    Some(RunReadout::Status(text)) => (Some(text), false),
                    Some(RunReadout::OneShot { who, text })
                        if context.kind == ActionKind::KeyLogic
                            && matches!(who, Who::Child(_))
                            && child_of(context, who)
                                .is_some_and(|child| child.slot() == Some(ChildSlot::Single)) =>
                    {
                        (Some(text), true)
                    }
                    _ => (None, false),
                };
                let expires = last && complete;
                context.memory.report_failed = last && report.is_some() && !complete && !one_shot;
                context.memory.report = report;
                if last {
                    context.memory.run = None;
                }
                (expires, last && context.memory.report_failed, one_shot)
            } else {
                (false, false, false)
            }
        };
        if failed {
            self.arm_face_failure(id, FaceFailureSource::Run(failed_who.unwrap_or(Who::Top)));
        }
        if one_shot {
            self.arm_report_expiry(id);
        }
        if expires {
            let (token, _) = self.schedule(
                id,
                std::time::Duration::from_secs(5),
                Timer::ContainerComplete,
            );
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.completion_token = Some(token);
            }
        }
    }

    fn start_trigger_feedback(&mut self, id: &ContextId, slot: u8, failed: bool) {
        let generation = self.token();
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.trigger_feedback_generation = generation;
            context.memory.trigger_feedback = trigger_feedback_frame(slot, failed, generation, 0);
        }
        let times: Vec<u64> = if failed {
            TRIGGER_FAILURE_TIMELINE.iter().map(|&(at, _)| at).collect()
        } else {
            TRIGGER_SUCCESS_TIMELINE.iter().map(|&(at, _)| at).collect()
        };
        for (frame, delay) in times.into_iter().enumerate().skip(1) {
            self.schedule(
                id,
                std::time::Duration::from_millis(delay),
                Timer::TriggerFeedback {
                    generation,
                    frame: u8::try_from(frame).unwrap_or(u8::MAX),
                },
            );
        }
    }

    /// An Audio condition step.
    fn condition(&self, id: &ContextId, who: Who) -> bool {
        let Some(child) = self
            .contexts
            .get(id)
            .and_then(|context| child_of(context, who))
        else {
            return false;
        };
        let Some(settings) = child.settings.settings() else {
            return false;
        };
        let rows = self.services.rows();
        if !rows.connected {
            return false;
        }
        let Some(target) = settings.get("target").and_then(Value::as_object) else {
            return false;
        };
        let row = rows.row(target);
        match settings.get("predicate").and_then(Value::as_str) {
            Some("available") => row.is_some_and(|row| row.available),
            Some(predicate) => row.is_some_and(|row| {
                row.available && (row.muted == Some(true)) == (predicate == "muted")
            }),
            None => false,
        }
    }

    /// One audio operation; the peer must be connected.
    pub(super) async fn audio(
        &self,
        operation: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, String> {
        self.services.audio(operation, arguments).await
    }
}

fn trigger_slot_index(slot: ChildSlot) -> u8 {
    match slot {
        ChildSlot::RotateCcw => 0,
        ChildSlot::RotateCw => 2,
        ChildSlot::Single | ChildSlot::Double | ChildSlot::Hold | ChildSlot::Press => 1,
    }
}

fn trigger_feedback_frame(
    slot: u8,
    failed: bool,
    generation: u64,
    frame: u8,
) -> Option<myxstream_actions::presentation::TriggerFeedback> {
    let index = usize::from(frame);
    if failed {
        TRIGGER_FAILURE_TIMELINE.get(index).map(|&(_, offset_x)| {
            myxstream_actions::presentation::TriggerFeedback {
                generation,
                failed,
                slot,
                scale: 100,
                offset_x,
            }
        })
    } else {
        TRIGGER_SUCCESS_TIMELINE.get(index).map(|&(_, scale)| {
            myxstream_actions::presentation::TriggerFeedback {
                generation,
                failed,
                slot,
                scale,
                offset_x: 0,
            }
        })
    }
}

/// The target of a valid momentary Mute.
fn momentary_target(context: &Context) -> Option<myxstream_actions::Settings> {
    let settings = context.settings.settings()?;
    if settings.get("behaviour").and_then(Value::as_str) != Some("momentary") {
        return None;
    }
    settings.get("target").and_then(Value::as_object).cloned()
}

/// `{target}` arguments.
pub(super) fn target_arguments(target: &myxstream_actions::Settings) -> Map<String, Value> {
    let mut arguments = Map::new();
    arguments.insert("target".into(), Value::Object(target.to_owned()));
    arguments
}

/// The control `who` names inside `context` (`None` for its own action).
pub(super) fn child_of(context: &Context, who: Who) -> Option<&super::context::Child> {
    match who {
        Who::Top => None,
        Who::Child(index) => context.children.get(index),
        Who::Double => context.double_press.as_ref(),
        Who::Hold => context.hold.as_ref(),
        Who::Bank(index) => context.bank.get(index),
    }
}

/// The control a Key Logic key runs in `slot`: a Key Logic child by its
/// `container.slot`, or for a key with gesture actions its own action
/// (single), its Double press or its Hold.
fn logic_child(context: &Context, slot: ChildSlot) -> Option<Who> {
    if context.kind == ActionKind::KeyLogic {
        return context
            .children
            .iter()
            .position(|child| child.slot() == Some(slot))
            .map(Who::Child);
    }
    match slot {
        ChildSlot::Single => Some(Who::Top),
        ChildSlot::Double => context.double_press.as_ref().map(|_| Who::Double),
        ChildSlot::Hold => context.hold.as_ref().map(|_| Who::Hold),
        ChildSlot::RotateCcw | ChildSlot::Press | ChildSlot::RotateCw => None,
    }
}

#[cfg(test)]
mod timer_binding_tests;

mod timer_binding;
use timer_binding::timer_binding_equal;
