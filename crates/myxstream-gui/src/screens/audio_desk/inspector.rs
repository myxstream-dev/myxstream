//! Audio Desk II inspector state and mutations. Pending values are
//! application state and every deadline is polled by the root's one Audio
//! Desk tick.
//! `tests` holds inspector timing contracts and effect input defaults.
//! `effect_writes` holds inspector writes for channel effects, limiters and loudness.

mod effect_writes;

use std::time::{Duration, Instant};

use iced::Task;
use myxstream_ipc::dto::audio::effect::Effect;
use myxstream_ipc::dto::audio::model::{Channel, Limiter, Loudness};
use myxstream_mixer::model::EffectKind;
use myxstream_widgets::audio::{GraphEvent, GraphValues, SignalHistory};
use myxstream_widgets::focus::FocusId;

use super::{
    AudioDesk, CellTab, DuckingDraft, InputTab, InspectorFailure, InspectorWrite, LimiterDraft,
    LoudnessDraft, Message, OutputTab, Selection, lookup, rpc,
};
use crate::app::{CollectSemantics, RootCtx, Workspace};
use crate::model::audio::AudioModel;
use crate::vm::effects::{self, EffectRow};

pub(super) const DUCKING_GUARD: Duration = Duration::from_millis(1500);
pub(super) const BOOST_FLUSH: Duration = Duration::from_millis(70);
pub(super) const BOOST_GUARD: Duration = Duration::from_millis(4000);
pub(super) const EFFECT_FLUSH: Duration = Duration::from_millis(150);
pub(super) const EFFECT_GUARD: Duration = Duration::from_millis(8000);
pub(super) const LIMITER_FLUSH: Duration = Duration::from_millis(50);
pub(super) const LIMITER_GUARD: Duration = Duration::from_millis(1500);
pub(super) const LOUDNESS_GUARD: Duration = Duration::from_millis(1500);

fn row_from_effect(effect: &Effect) -> EffectRow {
    EffectRow {
        id: effect.id().as_str().to_owned(),
        kind: effects::from_wire(effect.kind()),
        enabled: effect.enabled(),
        parameters: effect
            .parameters()
            .iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    }
}

fn limiter_from_model(value: &Limiter) -> LimiterDraft {
    LimiterDraft {
        ceiling_dbtp: value.ceiling_dbtp.get(),
        release_ms: value.release_ms.get(),
        true_peak: value.true_peak,
        enabled: value.enabled,
    }
}

fn loudness_from_model(value: &Loudness) -> LoudnessDraft {
    LoudnessDraft {
        target_lufs: value.target_lufs.get(),
        mode: value.mode,
    }
}

impl AudioDesk {
    pub(super) fn outputs_alignable(&self, model: &crate::model::audio::AudioModel) -> bool {
        let mut assigned = std::collections::BTreeSet::new();
        for output in &model.mixes {
            let node = output.desired_output.as_str();
            if node.is_empty() {
                continue;
            }
            let Some(report) = self.latencies().get(node) else {
                return false;
            };
            if !report.minimum_ms().get().is_finite() {
                return false;
            }
            assigned.insert(node);
        }
        assigned.len() >= 2
    }

    pub(super) fn inspector_rpc_failed(
        &mut self,
        write: InspectorWrite,
        failure: &InspectorFailure,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match write {
            InspectorWrite::Ducking => self.inspector_state.ducking = None,
            InspectorWrite::Boost => self.inspector_state.boost = None,
            InspectorWrite::Effects => {
                if let Some(revision) = failure.current_revision
                    && let Some((id, rows, at, dirty, sent_revision)) =
                        &mut self.inspector_state.effects
                {
                    *at = ctx.now();
                    *dirty = false;
                    *sent_revision = Some(revision);
                    return rpc::set_effects(ctx.audio().handle(), id, rows, revision);
                }
                self.inspector_state.effects = None;
                self.refresh_effect_graphs(ctx);
            }
            InspectorWrite::Limiter => {
                self.inspector_state.limiter = None;
                self.refresh_limiter_graph(ctx);
            }
            InspectorWrite::Loudness => self.inspector_state.loudness = None,
        }
        Task::none()
    }

    pub(super) fn loudness_reading(
        &self,
        output: &str,
    ) -> Option<&myxstream_ipc::dto::audio::meter::LoudnessReading> {
        self.ui.loudness.get(output)
    }

    pub(super) fn effect_reduction(&self, channel: &str, effect: &str) -> Option<(f64, bool)> {
        self.ui
            .effect_reduction
            .get(&(channel.to_owned(), effect.to_owned()))
            .copied()
    }

    pub(super) fn effect_graph(&self, effect: &str) -> Option<&GraphValues> {
        self.inspector_state.effect_graphs.get(effect)
    }

    pub(super) fn selected_eq_band(&self, effect: &str) -> usize {
        self.inspector_state
            .selected_eq_bands
            .get(effect)
            .copied()
            .unwrap_or(1)
    }

    pub(super) fn add_effect_kind(&self, rows: &[EffectRow]) -> Option<EffectKind> {
        self.inspector_state
            .add_effect_kind
            .filter(|kind| !rows.iter().any(|row| row.kind == *kind))
            .or_else(|| {
                effects::KINDS
                    .into_iter()
                    .find(|kind| !rows.iter().any(|row| row.kind == *kind))
            })
    }

    pub(super) fn limiter_graph(&self) -> Option<&GraphValues> {
        self.inspector_state.limiter_graph.as_ref()
    }

    pub(super) fn channel_history(&self, channel: &str) -> Option<&SignalHistory> {
        self.channel_histories.get(channel)
    }

    pub(super) fn output_history(&self, output: &str) -> Option<&SignalHistory> {
        self.output_histories.get(output)
    }

    pub(super) const fn cell_tab(&self) -> CellTab {
        self.inspector_state.cell_tab
    }

    pub(super) const fn input_tab(&self) -> InputTab {
        self.inspector_state.input_tab
    }

    pub(super) const fn output_tab(&self) -> OutputTab {
        self.inspector_state.output_tab
    }

    pub(super) fn name_draft(&self) -> &str {
        self.inspector_state.name_draft.as_str()
    }

    /// Whether the Name field's draft would rename the selected channel:
    /// trimmed, non-empty and different from the stored name. Return and
    /// the Save button commit only then.
    pub(super) fn name_savable(&self, model: &AudioModel) -> bool {
        let value = self.inspector_state.name_draft.trim();
        !value.is_empty()
            && match &self.selection {
                Some(Selection::Input(id)) => lookup::input_name(model, id) != value,
                Some(Selection::Output(id)) => lookup::output_name(model, id) != value,
                Some(Selection::Cell { .. }) | None => false,
            }
    }

    pub(super) fn effect_rows(&self, channel: &Channel) -> Vec<EffectRow> {
        self.inspector_state
            .effects
            .as_ref()
            .filter(|(id, ..)| id == channel.id.as_str())
            .map_or_else(
                || {
                    channel
                        .effects
                        .as_slice()
                        .iter()
                        .map(row_from_effect)
                        .collect()
                },
                |(_, rows, ..)| rows.clone(), // clone: the view owns a stable optimistic projection.
            )
    }

    pub(super) fn open_effect(&self) -> Option<&str> {
        self.inspector_state.open_effect.as_deref()
    }

    pub(super) const fn open_output_effect(&self) -> Option<super::OutputEffect> {
        self.inspector_state.open_output_effect
    }

    pub(super) fn add_output_effect(
        &self,
        limiter_present: bool,
        loudness_present: bool,
    ) -> Option<super::OutputEffect> {
        self.inspector_state
            .add_output_effect
            .filter(|kind| match kind {
                super::OutputEffect::Limiter => !limiter_present,
                super::OutputEffect::Loudness => !loudness_present,
            })
            .or_else(|| (!limiter_present).then_some(super::OutputEffect::Limiter))
            .or_else(|| (!loudness_present).then_some(super::OutputEffect::Loudness))
    }

    pub(super) fn shown_boost(&self, channel: &Channel) -> f64 {
        self.inspector_state
            .boost
            .as_ref()
            .filter(|(id, ..)| id == channel.id.as_str())
            .map_or(channel.boost_db.get(), |(_, value, ..)| *value)
    }

    pub(super) fn shown_limiter(
        &self,
        output: &str,
        model: Option<&Limiter>,
    ) -> Option<LimiterDraft> {
        self.inspector_state
            .limiter
            .as_ref()
            .filter(|(id, ..)| id == output)
            .map(|(_, value, ..)| *value)
            .or_else(|| model.map(limiter_from_model))
    }

    pub(super) fn shown_loudness(&self, output: &str, model: Option<&Loudness>) -> LoudnessDraft {
        self.inspector_state
            .loudness
            .as_ref()
            .filter(|(id, ..)| id == output)
            .map_or_else(
                || model.map_or_else(LoudnessDraft::default, loudness_from_model),
                |(_, value, ..)| *value,
            )
    }

    pub(super) fn shown_ducking(&self, fallback: DuckingDraft) -> DuckingDraft {
        self.inspector_state
            .ducking
            .as_ref()
            .map_or(fallback, |(draft, _)| draft.clone()) // clone: controls own one stable whole-envelope value.
    }

    /// Selection-dependent drafts follow the selected input and output ids.
    pub(super) fn sync_inspector(&mut self, ctx: &mut RootCtx<'_>) {
        match &self.selection {
            Some(Selection::Cell { input, output }) => {
                let key = format!("{input}:{output}");
                if self.inspector_state.name_id != key {
                    self.inspector_state.name_id = key;
                    self.inspector_state.cell_tab = CellTab::General;
                    self.inspector_state.ducking = None;
                }
                self.inspector_state.input_tab = InputTab::General;
            }
            Some(Selection::Input(id)) => {
                if self.inspector_state.name_id != *id {
                    self.inspector_state.name_id = id.clone(); // clone: draft identity outlives the borrowed selection.
                    self.inspector_state.name_draft =
                        lookup::input_name(ctx.audio().model(), id).to_owned();
                    self.inspector_state.boost = None;
                    self.inspector_state.effects = None;
                    self.inspector_state.open_effect = None;
                }
                self.refresh_effect_graphs(ctx);
            }
            Some(Selection::Output(id)) => {
                if self.inspector_state.name_id != *id {
                    self.inspector_state.name_id = id.clone(); // clone: draft identity outlives the borrowed selection.
                    self.inspector_state.name_draft =
                        lookup::output_name(ctx.audio().model(), id).to_owned();
                }
                if self.inspector_state.output_tab_id != *id {
                    self.inspector_state.output_tab_id = id.clone(); // clone: tab identity is screen state.
                    self.inspector_state.output_tab = OutputTab::General;
                    self.inspector_state.limiter = None;
                    self.inspector_state.loudness = None;
                    self.inspector_state.open_output_effect = None;
                    self.inspector_state.add_output_effect = None;
                }
                self.refresh_limiter_graph(ctx);
                self.inspector_state.input_tab = InputTab::General;
            }
            None => {
                self.inspector_state.input_tab = InputTab::General;
                self.inspector_state.cell_tab = CellTab::General;
            }
        }
    }

    pub(super) fn inspector_deadline(&self) -> Option<Instant> {
        [
            self.inspector_state
                .ducking
                .as_ref()
                .map(|(_, at)| *at + DUCKING_GUARD),
            self.inspector_state
                .boost
                .as_ref()
                .map(|(_, _, at, dirty)| *at + if *dirty { BOOST_FLUSH } else { BOOST_GUARD }),
            self.inspector_state
                .effects
                .as_ref()
                .map(|(_, _, at, dirty, _)| *at + if *dirty { EFFECT_FLUSH } else { EFFECT_GUARD }),
            self.inspector_state
                .limiter
                .as_ref()
                .map(|(_, _, at, dirty)| *at + if *dirty { LIMITER_FLUSH } else { LIMITER_GUARD }),
            self.inspector_state
                .loudness
                .as_ref()
                .map(|(_, _, at)| *at + LOUDNESS_GUARD),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(super) fn inspector_tick(
        &mut self,
        now: Instant,
        ctx: &mut RootCtx<'_>,
    ) -> Vec<Task<Message>> {
        let mut tasks = Vec::new();
        if let Some((id, value, at, dirty)) = &mut self.inspector_state.boost {
            if *dirty && now >= *at + BOOST_FLUSH {
                *dirty = false;
                tasks.push(rpc::channel_boost(ctx.audio().handle(), id, *value));
            } else if !*dirty && now >= *at + BOOST_GUARD {
                self.inspector_state.boost = None;
            }
        }
        if let Some((id, rows, at, dirty, sent_revision)) = &mut self.inspector_state.effects {
            if *dirty && now >= *at + EFFECT_FLUSH {
                *dirty = false;
                let revision = ctx
                    .audio()
                    .model()
                    .channels
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map(|channel| channel.effects_revision);
                if let Some(revision) = revision {
                    *at = now;
                    *sent_revision = Some(revision);
                    tasks.push(rpc::set_effects(ctx.audio().handle(), id, rows, revision));
                }
            } else if !*dirty && now >= *at + EFFECT_GUARD {
                self.inspector_state.effects = None;
            }
        }
        if let Some((id, value, at, dirty)) = &mut self.inspector_state.limiter {
            if *dirty && now >= *at + LIMITER_FLUSH {
                *dirty = false;
                *at = now;
                tasks.push(rpc::limiter(ctx.audio().handle(), id, Some(*value)));
            } else if !*dirty && now >= *at + LIMITER_GUARD {
                self.inspector_state.limiter = None;
            }
        }
        if self
            .inspector_state
            .ducking
            .as_ref()
            .is_some_and(|(_, at)| now >= *at + DUCKING_GUARD)
        {
            self.inspector_state.ducking = None;
        }
        if self
            .inspector_state
            .loudness
            .as_ref()
            .is_some_and(|(_, _, at)| now >= *at + LOUDNESS_GUARD)
        {
            self.inspector_state.loudness = None;
        }
        tasks
    }

    pub(super) fn reconcile_inspector(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some((id, value, _, _)) = &self.inspector_state.boost
            && ctx
                .audio()
                .model()
                .channels
                .iter()
                .any(|row| row.id.as_str() == id && (row.boost_db.get() - *value).abs() < 0.01)
        {
            self.inspector_state.boost = None;
        }
        if let Some((id, rows, _, _, sent_revision)) = &self.inspector_state.effects
            && let Some(channel) = ctx
                .audio()
                .model()
                .channels
                .iter()
                .find(|row| row.id.as_str() == id)
        {
            let echoed: Vec<_> = channel
                .effects
                .as_slice()
                .iter()
                .map(row_from_effect)
                .collect();
            if sent_revision.is_some_and(|revision| channel.effects_revision > revision)
                || echoed == *rows
            {
                self.inspector_state.effects = None;
            }
        }
        if let Some((id, value, _, _)) = &self.inspector_state.limiter
            && ctx
                .audio()
                .model()
                .mixes
                .iter()
                .find(|row| row.id.as_str() == id)
                .and_then(|row| row.limiter.as_ref())
                .map(limiter_from_model)
                == Some(*value)
        {
            self.inspector_state.limiter = None;
        }
        if let Some((id, value, _)) = &self.inspector_state.loudness
            && ctx
                .audio()
                .model()
                .mixes
                .iter()
                .find(|row| row.id.as_str() == id)
                .and_then(|row| row.loudness.as_ref())
                .map(loudness_from_model)
                == Some(*value)
        {
            self.inspector_state.loudness = None;
        }
        self.sync_inspector(ctx);
    }

    fn refresh_effect_graphs(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(channel) = self.selected_channel(ctx) else {
            self.inspector_state.effect_graphs.clear();
            return;
        };
        let rows = self.effect_rows(channel);
        self.inspector_state.effect_graphs = rows
            .iter()
            .map(|row| (row.id.clone(), row.graph_values())) // clone: the graph cache owns stable effect ids.
            .collect();
        self.inspector_state
            .selected_eq_bands
            .retain(|id, _| rows.iter().any(|row| row.id == *id));
    }

    fn refresh_limiter_graph(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(id) = self.selected_output(ctx) else {
            self.inspector_state.limiter_graph = None;
            return;
        };
        let model = ctx
            .audio()
            .model()
            .mixes
            .iter()
            .find(|row| row.id.as_str() == id)
            .and_then(|row| row.limiter.as_ref());
        let ceiling = self
            .shown_limiter(&id, model)
            .map(|value| value.ceiling_dbtp);
        self.inspector_state.limiter_graph = Some(GraphValues::limiter(ceiling));
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive inspector message router"
    )]
    pub(super) fn inspector_message(
        &mut self,
        message: Message,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        let task = match message {
            Message::CellTab(tab) => {
                if tab == CellTab::Ducking
                    && !self.selected_cell(ctx).is_some_and(|(_, _, routed)| routed)
                {
                    Task::none()
                } else {
                    self.inspector_state.cell_tab = tab;
                    self.sync_selection(ctx);
                    self.focus_primary(ctx)
                }
            }
            Message::InputTab(tab) => {
                self.inspector_state.input_tab = tab;
                self.sync_selection(ctx);
                self.focus_primary(ctx)
            }
            Message::OutputTab(tab) => {
                self.inspector_state.output_tab = tab;
                if tab == OutputTab::Effects && self.inspector_state.open_output_effect.is_none() {
                    let effect = self.selected_output(ctx).and_then(|id| {
                        ctx.audio()
                            .model()
                            .mixes
                            .iter()
                            .find(|output| output.id.as_str() == id)
                            .and_then(|output| {
                                output
                                    .limiter
                                    .is_some()
                                    .then_some(super::OutputEffect::Limiter)
                                    .or_else(|| {
                                        output
                                            .loudness
                                            .is_some()
                                            .then_some(super::OutputEffect::Loudness)
                                    })
                            })
                    });
                    self.inspector_state.open_output_effect = effect;
                }
                self.sync_selection(ctx);
                self.focus_primary(ctx)
            }
            Message::RouteCell => {
                let task = self
                    .selected_cell(ctx)
                    .map_or_else(Task::none, |(input, output, _)| {
                        rpc::route_cell(ctx.audio().handle(), &input, &output)
                    });
                ctx.focus_control(FocusId("audioCellLevelSlider".to_owned()));
                task
            }
            Message::UnrouteCell => self.request_unroute(ctx),
            Message::CellBalance(value) => {
                self.selected_cell(ctx)
                    .map_or_else(Task::none, |(input, output, routed)| {
                        if routed {
                            rpc::route_balance(ctx.audio().handle(), &input, &output, value)
                        } else {
                            Task::none()
                        }
                    })
            }
            Message::CellSendPoint(value) => {
                self.selected_cell(ctx)
                    .map_or_else(Task::none, |(input, output, routed)| {
                        if routed {
                            rpc::route_send_point(ctx.audio().handle(), &input, &output, value)
                        } else {
                            Task::none()
                        }
                    })
            }
            Message::OpenDucking => {
                self.inspector_state.cell_tab = CellTab::Ducking;
                Task::none()
            }
            Message::Ducking(draft) => {
                let task =
                    self.selected_cell(ctx)
                        .map_or_else(Task::none, |(input, output, routed)| {
                            if routed {
                                rpc::set_ducking(ctx.audio().handle(), &input, &output, &draft)
                            } else {
                                Task::none()
                            }
                        });
                self.inspector_state.ducking = Some((draft, ctx.now()));
                task
            }
            Message::DuckingTrigger(trigger_id) => {
                let Some((input, _, _)) = self.selected_cell(ctx) else {
                    return Some(Task::none());
                };
                let Some((mix_id, fallback)) = ctx
                    .audio()
                    .model()
                    .routes
                    .iter()
                    .find(|row| {
                        row.channel_id.as_str() == input
                            && matches!(&self.selection, Some(Selection::Cell { output, .. }) if row.mix_id.as_str() == output)
                    })
                    .map(|route| {
                        let fallback = route.ducking.as_ref().map_or_else(
                            || DuckingDraft::with_trigger(trigger_id.clone()), // clone: the fallback and chosen envelope each own the id.
                            |value| DuckingDraft {
                                enabled: value.enabled,
                                trigger_id: value.trigger_channel_id.as_str().to_owned(),
                                threshold_dbfs: value.threshold_dbfs.get(),
                                attenuation_db: value.attenuation_db.get(),
                                attack_ms: value.attack_ms.get(),
                                hold_ms: value.hold_ms.get(),
                                release_ms: value.release_ms.get(),
                            },
                        );
                        (route.mix_id.as_str().to_owned(), fallback)
                    })
                else {
                    return Some(Task::none());
                };
                let mut next = self.shown_ducking(fallback);
                next.trigger_id = trigger_id;
                let task = rpc::set_ducking(ctx.audio().handle(), &input, &mix_id, &next);
                self.inspector_state.ducking = Some((next, ctx.now()));
                task
            }
            Message::ClearDucking => self.request_clear_ducking(ctx),
            Message::NameEdited(text) => {
                self.inspector_state.name_draft = text;
                Task::none()
            }
            Message::CommitName => self.commit_name(ctx),
            Message::PickColour(colour) => self.pick_colour(colour, ctx),
            Message::InputSource(source) => self.set_source(source, ctx),
            Message::Boost(value) => {
                if let Some(Selection::Input(id)) = &self.selection {
                    self.inspector_state.boost =
                        Some((id.clone(), (value * 2.0).round() / 2.0, ctx.now(), true)); // clone: pending draft owns the selected id.
                }
                Task::none()
            }
            Message::RemoveInput => self.request_remove_input(ctx),
            Message::RemoveOutput => self.request_remove_output(ctx),
            Message::Unpin(app) => self.request_unpin(app, ctx),
            Message::Pin(app) => match &self.selection {
                Some(Selection::Input(id)) if id != "system" => {
                    rpc::assign(ctx.audio().handle(), &app, Some(id.as_str()))
                }
                _ => Task::none(),
            },
            Message::EffectOpen(id) => {
                self.inspector_state.open_effect = id;
                Task::none()
            }
            Message::EffectAdd(kind) => self.effect_add(kind, ctx),
            Message::EffectMove {
                effect_id,
                direction,
            } => self.effect_move(&effect_id, direction, ctx),
            Message::EffectToggle(effect_id) => {
                self.effect_change(&effect_id, false, ctx, |row| row.enabled = !row.enabled)
            }
            Message::EffectRemove(effect_id) => self.effect_remove(&effect_id, ctx),
            Message::EffectParameter {
                effect_id,
                name,
                value,
                coalesced,
            } => self.effect_parameter(&effect_id, name, value, coalesced, ctx),
            Message::EffectReset(effect_id) => {
                self.effect_change(&effect_id, false, ctx, effects::reset)
            }
            Message::EffectPreset { effect_id, preset } => {
                self.effect_preset(&effect_id, preset, ctx)
            }
            Message::EffectEqAdd(effect_id) => self.effect_change(&effect_id, false, ctx, |row| {
                if row.kind == EffectKind::Equalizer {
                    let (_, maximum, default) = effects::eq_band_count_spec();
                    let count = row.parameter("bandCount").unwrap_or(default);
                    let _changed =
                        effects::set_parameter(row, "bandCount", (count + 1.0).min(maximum));
                }
            }),
            Message::EffectEqRemove(effect_id) => {
                let selected = self
                    .effect_base(ctx)
                    .and_then(|(_, rows)| {
                        rows.iter()
                            .find(|row| row.id == effect_id)
                            .map(|row| self.selected_eq_band(&row.id))
                    })
                    .unwrap_or(1);
                self.effect_change(&effect_id, false, ctx, |row| {
                    let _changed = effects::remove_eq_band(row, selected);
                })
            }
            Message::EffectEqSelect { effect_id, band } => {
                if let Some((_, rows)) = self.effect_base(ctx)
                    && let Some(row) = rows.iter().find(|row| row.id == effect_id)
                    && row.kind == EffectKind::Equalizer
                {
                    self.inspector_state
                        .selected_eq_bands
                        .insert(row.id.clone(), band); // clone: selection persists by stable effect id.
                }
                Task::none()
            }
            Message::EffectKind { effect_id, kind } => {
                let duplicate = self.effect_base(ctx).is_some_and(|(_, rows)| {
                    rows.iter()
                        .any(|row| row.id != effect_id && row.kind == kind)
                });
                if duplicate {
                    Task::none()
                } else {
                    self.effect_change(&effect_id, false, ctx, |row| {
                        let replacement = EffectRow::with_defaults(row.id.as_str(), kind);
                        row.kind = kind;
                        row.parameters = replacement.parameters;
                    })
                }
            }
            Message::EffectUndo(redo) => self.effect_history(redo, ctx),
            Message::EffectGraph { effect_id, event } => {
                self.effect_graph_event(&effect_id, event, ctx)
            }
            Message::EffectReorder { effect_id, to } => self.effect_reorder(&effect_id, to, ctx),
            Message::EffectAddKind(kind) => {
                self.inspector_state.add_effect_kind = Some(kind);
                Task::none()
            }
            Message::EffectAddSelected => {
                let rows = self
                    .effect_base(ctx)
                    .map_or_else(Vec::new, |(_, rows)| rows);
                let kind = self.add_effect_kind(&rows);
                kind.map_or_else(Task::none, |kind| self.effect_add(kind, ctx))
            }
            Message::OutputEffectOpen(effect) => {
                self.inspector_state.open_output_effect = effect;
                Task::none()
            }
            Message::OutputEffectAddKind(effect) => {
                self.inspector_state.add_output_effect = Some(effect);
                Task::none()
            }
            Message::OutputEffectAddSelected => {
                let Some(id) = self.selected_output(ctx) else {
                    return Some(Task::none());
                };
                let model = ctx
                    .audio()
                    .model()
                    .mixes
                    .iter()
                    .find(|output| output.id.as_str() == id);
                let selected = self.add_output_effect(
                    model.is_some_and(|output| output.limiter.is_some()),
                    model.is_some_and(|output| output.loudness.is_some()),
                );
                match selected {
                    Some(super::OutputEffect::Limiter) => {
                        self.inspector_state.open_output_effect =
                            Some(super::OutputEffect::Limiter);
                        self.set_limiter(Some(super::LimiterDraft::default()), false, ctx)
                    }
                    Some(super::OutputEffect::Loudness) => {
                        self.inspector_state.open_output_effect =
                            Some(super::OutputEffect::Loudness);
                        self.set_loudness(super::LoudnessDraft::default(), ctx)
                    }
                    None => Task::none(),
                }
            }
            Message::OutputDevice(node) => {
                self.selected_output(ctx).map_or_else(Task::none, |id| {
                    Task::batch([
                        rpc::set_output(ctx.audio().handle(), &id, &node),
                        rpc::latencies(ctx.audio().handle()),
                    ])
                })
            }
            Message::OutputDelay(value) => {
                self.selected_output(ctx).map_or_else(Task::none, |id| {
                    rpc::output_delay(ctx.audio().handle(), &id, value)
                })
            }
            Message::AlignOutputs => {
                if self.outputs_alignable(ctx.audio().model()) {
                    rpc::align_outputs(ctx.audio().handle())
                } else {
                    Task::none()
                }
            }
            Message::PlayTestClick => self
                .selected_output(ctx)
                .map_or_else(Task::none, |id| rpc::test_click(ctx.audio().handle(), &id)),
            Message::Limiter(value, coalesced) => self.set_limiter(value, coalesced, ctx),
            Message::RemoveLimiter => self.request_remove_limiter(ctx),
            Message::LimiterGraph(event) => self.limiter_graph_event(event, ctx),
            Message::Loudness(value) => self.set_loudness(value, ctx),
            Message::RemoveLoudness => self.request_remove_loudness(ctx),
            Message::ResetLoudness => self.selected_output(ctx).map_or_else(Task::none, |id| {
                rpc::reset_loudness(ctx.audio().handle(), &id)
            }),
            Message::OpenControlDesk => {
                ctx.select_workspace(Workspace::Control);
                Task::none()
            }
            _ => return None,
        };
        Some(task)
    }

    fn selected_cell(&self, ctx: &mut RootCtx<'_>) -> Option<(String, String, bool)> {
        let Selection::Cell { input, output } = self.selection.as_ref()? else {
            return None;
        };
        Some((
            input.clone(),  // clone: the RPC gesture owns the selected channel id.
            output.clone(), // clone: the RPC gesture owns the selected mix id.
            lookup::is_routed(ctx.audio().model(), input, output),
        )) // clone: RPC tasks own the stable ids.
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive selection/tab match keeps inspector focus routing auditable"
    )]
    pub(super) fn focus_primary(&self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(selection) = &self.selection else {
            return Task::none();
        };
        let scope = match selection {
            Selection::Cell { .. } => "liveMixInspector",
            Selection::Input(_) => "liveInputInspector",
            Selection::Output(_) => "liveOutputInspector",
        };
        let order = self.inspector_focus_order(ctx);
        ctx.focus().enter_scope(scope, order);
        let requested_at = ctx.focus().begin_focus_request();
        let (target, _) = match selection {
            Selection::Cell { input, output } => {
                if !lookup::is_routed(ctx.audio().model(), input, output) {
                    ("audioCellRoute".to_owned(), false)
                } else if self.inspector_state.cell_tab == CellTab::Ducking {
                    let has_trigger = ctx
                        .audio()
                        .model()
                        .channels
                        .iter()
                        .any(|row| row.id.as_str() != input);
                    let target = if has_trigger {
                        "audioDuckingEnabled"
                    } else {
                        "audioDuckingDone"
                    }
                    .to_owned();
                    (target, false)
                } else {
                    ("audioCellLevelSlider".to_owned(), false)
                }
            }
            Selection::Input(id) => match self.inspector_state.input_tab {
                InputTab::General => ("audioInspectorName".to_owned(), true),
                InputTab::Effects => {
                    let rows = ctx
                        .audio()
                        .model()
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .map_or_else(Vec::new, |channel| self.effect_rows(channel));
                    let target = self.inspector_state.open_effect.as_ref().map_or_else(
                        || {
                            if rows.is_empty() {
                                "audioEffectAdd".to_owned()
                            } else {
                                "audioEffectOpen:0".to_owned()
                            }
                        },
                        |open| {
                            rows.iter().position(|row| row.id == *open).map_or_else(
                                || "audioEffectAdd".to_owned(),
                                |index| format!("audioEffectToggle:{index}"),
                            )
                        },
                    );
                    (target, false)
                }
                InputTab::Deck if id != "system" => ("audioInputDelete".to_owned(), false),
                InputTab::Deck => ("audioInspectorTabs".to_owned(), false),
            },
            Selection::Output(id) => match self.inspector_state.output_tab {
                OutputTab::General => ("audioInspectorName".to_owned(), true),
                OutputTab::Timing => ("audioOutputDelay".to_owned(), false),
                OutputTab::Effects => {
                    let output = ctx
                        .audio()
                        .model()
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id);
                    let target = if output.and_then(|row| row.limiter.as_ref()).is_some() {
                        if self.inspector_state.open_output_effect
                            == Some(super::OutputEffect::Limiter)
                        {
                            "audioLimiterCeiling"
                        } else {
                            "audioLimiterEnabled"
                        }
                    } else if output.and_then(|row| row.loudness.as_ref()).is_some() {
                        if self.inspector_state.open_output_effect
                            == Some(super::OutputEffect::Loudness)
                        {
                            "audioLoudnessTarget"
                        } else {
                            "audioLoudnessEnabled"
                        }
                    } else {
                        "audioOutputEffectAdd"
                    };
                    (target.to_owned(), false)
                }
                OutputTab::Deck => ("audioOutputControlDesk".to_owned(), false),
            },
        };
        let target = myxstream_widgets::focus::FocusId(target);
        CollectSemantics::task().map(move |tree| Message::InspectorFocus {
            root: scope,
            target: target.clone(), // clone: the focus request can be yielded once by this task.
            requested_at,
            tree,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive visual focus order for every inspector tab"
    )]
    fn inspector_focus_order(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Vec<myxstream_widgets::focus::FocusId> {
        let mut ids: Vec<String> = match &self.selection {
            Some(Selection::Cell { .. }) if self.inspector_state.cell_tab == CellTab::Ducking => [
                "audioInspectorTabs",
                "audioDuckingEnabled",
                "audioDuckingTrigger",
                "audioDuckingThreshold",
                "audioDuckingAttenuation",
                "audioDuckingAttack",
                "audioDuckingHold",
                "audioDuckingRelease",
                "audioDuckingUnbind",
                "audioDuckingDone",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some(Selection::Cell { .. }) => [
                "audioInspectorTabs",
                "audioCellLevelSlider",
                "audioCellLevel",
                "audioCellBalance",
                "audioCellSendPoint",
                "audioCellMuted",
                "audioCellDucking",
                "audioCellUnroute",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some(Selection::Input(id)) => match self.inspector_state.input_tab {
                InputTab::General => {
                    let mut ids = [
                        "audioInspectorTabs",
                        "audioInspectorName",
                        "audioInspectorIcon",
                        "audioInspectorColour",
                        "audioInputSource",
                        "audioInputLevelSlider",
                        "audioInputLevel",
                        "audioInputBoostSlider",
                        "audioInputBoost",
                        "audioInputMuted",
                    ]
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                    if let Some(channel) = ctx
                        .audio()
                        .model()
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == id)
                    {
                        for app in channel.pins.as_slice() {
                            ids.push(format!("audioInputUnpin:{}", app.as_str()));
                        }
                    }
                    for stream in ctx
                        .audio()
                        .model()
                        .streams
                        .iter()
                        .filter(|stream| stream.channel_id.is_none())
                    {
                        ids.push(format!("audioInputPin:{}", stream.app.as_str()));
                    }
                    if id != "system" {
                        ids.push("audioInputDelete".to_owned());
                    }
                    ids
                }
                InputTab::Effects => {
                    let rows = ctx
                        .audio()
                        .model()
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .map_or_else(Vec::new, |channel| self.effect_rows(channel));
                    let mut ids = vec!["audioInspectorTabs".to_owned()];
                    ids.extend(["audioEffectUndo".to_owned(), "audioEffectRedo".to_owned()]);
                    for (index, row) in rows.iter().enumerate() {
                        for control in ["Drag", "Toggle", "Open"] {
                            ids.push(format!("audioEffect{control}:{index}"));
                        }
                        if self.inspector_state.open_effect.as_ref() == Some(&row.id) {
                            for field in crate::vm::effects::fields(row.kind) {
                                ids.push(format!("audioEffectParameter:{index}:{}", field.name));
                            }
                            match row.kind {
                                EffectKind::Compressor => ids.extend([
                                    "audioEffectVoice".to_owned(),
                                    "audioEffectBroadcast".to_owned(),
                                ]),
                                EffectKind::Equalizer => ids.extend([
                                    "audioEffectEqBandLow".to_owned(),
                                    "audioEffectEqBandMid".to_owned(),
                                    "audioEffectEqBandHigh".to_owned(),
                                    "audioEffectEqAdd".to_owned(),
                                    "audioEffectEqRemove".to_owned(),
                                    "audioEffectEqTypeLowShelf".to_owned(),
                                    "audioEffectEqTypeBell".to_owned(),
                                    "audioEffectEqTypeHighShelf".to_owned(),
                                    "audioEffectEqTypeHighPass".to_owned(),
                                    "audioEffectEqTypeLowPass".to_owned(),
                                ]),
                                EffectKind::HighPass | EffectKind::LowPass => ids.extend([
                                    "audioEffectHighPass".to_owned(),
                                    "audioEffectLowPass".to_owned(),
                                    "audioEffectSlope6".to_owned(),
                                    "audioEffectSlope12".to_owned(),
                                    "audioEffectSlope24".to_owned(),
                                ]),
                                EffectKind::NoiseGate | EffectKind::DeEsser => {}
                            }
                            ids.extend([
                                format!("audioEffectUp:{index}"),
                                format!("audioEffectDown:{index}"),
                                "audioEffectReset".to_owned(),
                                "audioEffectRemove".to_owned(),
                            ]);
                        }
                    }
                    ids.extend([
                        "audioEffectAdd".to_owned(),
                        "audioEffectAddButton".to_owned(),
                        "audioInputDelete".to_owned(),
                    ]);
                    ids
                }
                InputTab::Deck => vec![
                    "audioInspectorTabs".to_owned(),
                    "audioInputDelete".to_owned(),
                ],
            },
            Some(Selection::Output(id)) => match self.inspector_state.output_tab {
                OutputTab::General => [
                    "audioInspectorTabs",
                    "audioInspectorName",
                    "audioInspectorIcon",
                    "audioInspectorColour",
                    "audioOutputDevice",
                    "audioOutputLevel",
                    "audioOutputMuted",
                    "audioOutputDelete",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                OutputTab::Timing => [
                    "audioInspectorTabs",
                    "audioOutputDelay",
                    "audioOutputAlign",
                    "audioOutputTestClick",
                    "audioOutputDelete",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                OutputTab::Effects => {
                    let output = ctx
                        .audio()
                        .model()
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id);
                    let mut ids = vec!["audioInspectorTabs".to_owned()];
                    if output.is_some_and(|row| row.limiter.is_some()) {
                        ids.extend([
                            "audioLimiterEnabled".to_owned(),
                            "audioLimiterOpen".to_owned(),
                        ]);
                        if self.inspector_state.open_output_effect
                            == Some(super::OutputEffect::Limiter)
                        {
                            ids.extend([
                                "audioLimiterCeiling".to_owned(),
                                "audioLimiterRelease".to_owned(),
                                "audioLimiterTruePeak".to_owned(),
                                "audioLimiterReset".to_owned(),
                                "audioLimiterRemove".to_owned(),
                            ]);
                        }
                    }
                    if output.is_some_and(|row| row.loudness.is_some()) {
                        ids.extend([
                            "audioLoudnessEnabled".to_owned(),
                            "audioLoudnessOpen".to_owned(),
                        ]);
                        if self.inspector_state.open_output_effect
                            == Some(super::OutputEffect::Loudness)
                        {
                            ids.extend([
                                "audioLoudnessTarget".to_owned(),
                                "audioLoudnessOff".to_owned(),
                                "audioLoudnessGentle".to_owned(),
                                "audioLoudnessStrict".to_owned(),
                                "audioLoudnessReset".to_owned(),
                                "audioLoudnessRemove".to_owned(),
                            ]);
                        }
                    }
                    if output.is_none_or(|row| row.limiter.is_none() || row.loudness.is_none()) {
                        ids.extend([
                            "audioOutputEffectAdd".to_owned(),
                            "audioOutputEffectAddButton".to_owned(),
                        ]);
                    }
                    ids.push("audioOutputDelete".to_owned());
                    ids
                }
                OutputTab::Deck => vec![
                    "audioInspectorTabs".to_owned(),
                    "audioOutputControlDesk".to_owned(),
                    "audioOutputDelete".to_owned(),
                ],
            },
            None => Vec::new(),
        };
        // The Name field's Save button follows the field. A disabled
        // button is no live Tab stop, so it drops out until a new name is
        // typed (the order is declared once, when the inspector is entered).
        if let Some(index) = ids.iter().position(|id| id == "audioInspectorName") {
            ids.insert(index + 1, super::NAME_SAVE_FOCUS.to_owned());
        }
        ids.into_iter()
            .map(myxstream_widgets::focus::FocusId)
            .collect()
    }

    fn selected_output(&self, _ctx: &mut RootCtx<'_>) -> Option<String> {
        match &self.selection {
            Some(Selection::Output(id)) => Some(id.clone()), // clone: RPC tasks own the stable id.
            _ => None,
        }
    }

    fn selected_channel<'a>(&self, ctx: &'a mut RootCtx<'_>) -> Option<&'a Channel> {
        let Some(Selection::Input(id)) = &self.selection else {
            return None;
        };
        ctx.audio()
            .model()
            .channels
            .iter()
            .find(|row| row.id.as_str() == id)
    }

    fn commit_name(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if !self.name_savable(ctx.audio().model()) {
            return Task::none();
        }
        let value = self.inspector_state.name_draft.trim();
        match &self.selection {
            Some(Selection::Input(id)) => rpc::rename_channel(ctx.audio().handle(), id, value),
            Some(Selection::Output(id)) => rpc::rename_mix(ctx.audio().handle(), id, value),
            Some(Selection::Cell { .. }) | None => Task::none(),
        }
    }

    fn pick_colour(
        &self,
        colour: myxstream_ipc::dto::audio::values::Swatch,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match &self.selection {
            Some(Selection::Input(id)) => rpc::channel_colour(ctx.audio().handle(), id, colour),
            Some(Selection::Output(id)) => rpc::mix_colour(ctx.audio().handle(), id, colour),
            _ => Task::none(),
        }
    }

    fn set_source(&mut self, source: String, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((channel_id, pins)) = self.selected_channel(ctx).map(|channel| {
            (
                channel.id.as_str().to_owned(),
                channel
                    .pins
                    .as_slice()
                    .iter()
                    .map(|app| app.as_str().to_owned())
                    .collect::<Vec<_>>(),
            )
        }) else {
            return Task::none();
        };
        if source.is_empty() {
            let task = rpc::channel_source(ctx.audio().handle(), &channel_id, "");
            self.open_dialog(
                super::Dialog::Applications {
                    provisional: Some(channel_id),
                },
                ctx,
            );
            task
        } else if !pins.is_empty() {
            self.request_source_switch(channel_id, source, pins, ctx);
            Task::none()
        } else {
            rpc::channel_source(ctx.audio().handle(), &channel_id, &source)
        }
    }

    fn request_unroute(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((input, output, routed)) = self.selected_cell(ctx) else {
            return Task::none();
        };
        if !routed {
            return Task::none();
        }
        let model = ctx.audio().model();
        let action = super::DestructiveAction::Unroute {
            input_name: lookup::input_name(model, &input).to_owned(),
            output_name: lookup::output_name(model, &output).to_owned(),
            input,
            output,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_remove_input(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(Selection::Input(id)) = &self.selection else {
            return Task::none();
        };
        if id == "system" {
            return Task::none();
        }
        let action = super::DestructiveAction::DeleteInput {
            name: lookup::input_name(ctx.audio().model(), id).to_owned(),
            // clone: the confirmation owns the id while the inspector keeps its selection.
            id: id.clone(),
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_remove_output(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(id) = self.selected_output(ctx) else {
            return Task::none();
        };
        let action = super::DestructiveAction::DeleteOutput {
            name: lookup::output_name(ctx.audio().model(), &id).to_owned(),
            id,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_clear_ducking(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((input, output, routed)) = self.selected_cell(ctx) else {
            return Task::none();
        };
        if !routed {
            return Task::none();
        }
        let model = ctx.audio().model();
        let action = super::DestructiveAction::UnbindDucking {
            input_name: lookup::input_name(model, &input).to_owned(),
            output_name: lookup::output_name(model, &output).to_owned(),
            input,
            output,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_unpin(&mut self, app: String, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(Selection::Input(id)) = &self.selection else {
            return Task::none();
        };
        let action = super::DestructiveAction::UnpinApplication {
            input_name: lookup::input_name(ctx.audio().model(), id).to_owned(),
            app,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_remove_limiter(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(output) = self.selected_output(ctx) else {
            return Task::none();
        };
        let action = super::DestructiveAction::RemoveLimiter {
            output_name: lookup::output_name(ctx.audio().model(), &output).to_owned(),
            output,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    fn request_remove_loudness(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(output) = self.selected_output(ctx) else {
            return Task::none();
        };
        let action = super::DestructiveAction::RemoveLoudness {
            output_name: lookup::output_name(ctx.audio().model(), &output).to_owned(),
            output,
        };
        self.open_dialog(super::Dialog::Destructive(action), ctx);
        Task::none()
    }

    pub(super) fn confirm_destructive(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(super::OpenDialog {
            dialog: super::Dialog::Destructive(action),
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        // clone: detach the action before closing the dialogue mutates its owner.
        let action = action.clone();
        match action {
            super::DestructiveAction::Unroute { input, output, .. } => {
                self.close_dialog_quietly(ctx);
                self.clear_selection(ctx);
                rpc::clear_route(ctx.audio().handle(), &input, &output)
            }
            super::DestructiveAction::DeleteInput { id, .. } => {
                self.close_dialog_quietly(ctx);
                self.clear_selection(ctx);
                rpc::remove_channel(ctx.audio().handle(), &id)
            }
            super::DestructiveAction::DeleteOutput { id, .. } => {
                self.close_dialog_quietly(ctx);
                self.clear_selection(ctx);
                rpc::remove_mix(ctx.audio().handle(), &id)
            }
            super::DestructiveAction::UnbindDucking { input, output, .. } => {
                self.close_dialog_quietly(ctx);
                self.inspector_state.cell_tab = CellTab::General;
                self.inspector_state.ducking = None;
                ctx.focus_control(myxstream_widgets::focus::FocusId(
                    "audioCellLevelSlider".to_owned(),
                ));
                rpc::clear_ducking(ctx.audio().handle(), &input, &output)
            }
            super::DestructiveAction::UnpinApplication { app, .. } => {
                self.close_dialog_quietly(ctx);
                ctx.focus_control(myxstream_widgets::focus::FocusId(
                    "audioApplicationsOpen".to_owned(),
                ));
                rpc::assign(ctx.audio().handle(), &app, None)
            }
            super::DestructiveAction::RemoveLimiter { output, .. } => {
                self.close_dialog_quietly(ctx);
                self.inspector_state.limiter = None;
                self.inspector_state.limiter_graph = Some(GraphValues::limiter(None));
                self.inspector_state.open_output_effect = None;
                ctx.focus_control(myxstream_widgets::focus::FocusId(
                    "audioOutputEffectAdd".to_owned(),
                ));
                rpc::limiter(ctx.audio().handle(), &output, None)
            }
            super::DestructiveAction::RemoveLoudness { output, .. } => {
                self.close_dialog_quietly(ctx);
                self.inspector_state.loudness = None;
                self.inspector_state.open_output_effect = None;
                ctx.focus_control(myxstream_widgets::focus::FocusId(
                    "audioOutputEffectAdd".to_owned(),
                ));
                rpc::remove_loudness(ctx.audio().handle(), &output)
            }
        }
    }
}

#[cfg(test)]
mod tests;
