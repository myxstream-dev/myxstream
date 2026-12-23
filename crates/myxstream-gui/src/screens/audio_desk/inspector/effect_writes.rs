//! Inspector writes for channel effects, limiters and loudness.

use super::{
    AudioDesk, EffectKind, EffectRow, GraphEvent, GraphValues, LimiterDraft, LoudnessDraft,
    Message, RootCtx, Task, effects, rpc,
};

impl AudioDesk {
    pub(super) fn effect_base(&self, ctx: &mut RootCtx<'_>) -> Option<(String, Vec<EffectRow>)> {
        let channel = self.selected_channel(ctx)?;
        Some((channel.id.as_str().to_owned(), self.effect_rows(channel)))
    }

    fn effect_publish(
        &mut self,
        id: String,
        rows: Vec<EffectRow>,
        coalesced: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let now = ctx.now();
        let first_dirty_at = self
            .inspector_state
            .effects
            .as_ref()
            .filter(|(pending_id, _, _, dirty, _)| pending_id == &id && *dirty && coalesced)
            .map_or(now, |(_, _, at, _, _)| *at);
        self.inspector_state.effect_graphs = rows
            .iter()
            .map(|row| (row.id.clone(), row.graph_values())) // clone: the graph cache owns stable effect ids.
            .collect();
        if coalesced {
            self.inspector_state.effects = Some((id, rows, first_dirty_at, true, None));
            return Task::none();
        }
        let revision = ctx
            .audio()
            .model()
            .channels
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|channel| channel.effects_revision);
        let Some(revision) = revision else {
            return Task::none();
        };
        self.inspector_state.effects = Some((id.clone(), rows.clone(), now, false, Some(revision))); // clone: optimistic state and RPC independently own the chain.
        rpc::set_effects(ctx.audio().handle(), &id, &rows, revision)
    }

    pub(super) fn effect_add(&mut self, kind: EffectKind, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((id, mut rows)) = self.effect_base(ctx) else {
            return Task::none();
        };
        if rows.len() >= myxstream_mixer::model::MAX_EFFECTS
            || rows.iter().any(|row| row.kind == kind)
        {
            return Task::none();
        }
        let Some(effect_id) = effects::new_id(&rows, kind) else {
            return Task::none();
        };
        rows.push(EffectRow::with_defaults(effect_id.as_str(), kind));
        self.inspector_state.open_effect = Some(effect_id);
        self.effect_publish(id, rows, false, ctx)
    }

    pub(super) fn effect_move(
        &mut self,
        effect_id: &str,
        direction: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((id, mut rows)) = self.effect_base(ctx) else {
            return Task::none();
        };
        let Some(index) = rows.iter().position(|row| row.id == effect_id) else {
            return Task::none();
        };
        let target = if direction < 0 {
            index.checked_sub(1)
        } else {
            index.checked_add(1)
        };
        let Some(target) = target.filter(|target| *target < rows.len()) else {
            return Task::none();
        };
        rows.swap(index, target);
        self.effect_publish(id, rows, false, ctx)
    }

    pub(super) fn effect_reorder(
        &mut self,
        effect_id: &str,
        to: usize,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((id, mut rows)) = self.effect_base(ctx) else {
            return Task::none();
        };
        let Some(from) = rows.iter().position(|row| row.id == effect_id) else {
            return Task::none();
        };
        if from >= rows.len() || to >= rows.len() || from == to {
            return Task::none();
        }
        let row = rows.remove(from);
        rows.insert(to, row);
        self.effect_publish(id, rows, false, ctx)
    }

    pub(super) fn effect_graph_event(
        &mut self,
        effect_id: &str,
        event: GraphEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            GraphEvent::Pressed { band } => {
                if let Some(band) = band
                    && let Some((_, rows)) = self.effect_base(ctx)
                    && let Some(row) = rows.iter().find(|row| row.id == effect_id)
                {
                    self.inspector_state
                        .selected_eq_bands
                        .insert(row.id.clone(), band); // clone: selection persists by stable effect id.
                }
                Task::none()
            }
            GraphEvent::Edited(edits) => {
                for edit in edits {
                    let _task = self.effect_parameter(effect_id, edit.key, edit.value, true, ctx);
                }
                Task::none()
            }
            GraphEvent::Reset { band, edit } => {
                if let Some(band) = band
                    && let Some((_, rows)) = self.effect_base(ctx)
                    && let Some(row) = rows.iter().find(|row| row.id == effect_id)
                {
                    self.inspector_state
                        .selected_eq_bands
                        .insert(row.id.clone(), band); // clone: selection persists by stable effect id.
                }
                self.effect_parameter(effect_id, edit.key, edit.value, false, ctx)
            }
            GraphEvent::Released => self.flush_effect_graph(ctx),
        }
    }

    fn flush_effect_graph(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((id, rows, at, dirty, sent_revision)) = self.inspector_state.effects.as_mut()
        else {
            return Task::none();
        };
        if !*dirty {
            return Task::none();
        }
        *dirty = false;
        let Some(revision) = ctx
            .audio()
            .model()
            .channels
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|channel| channel.effects_revision)
        else {
            return Task::none();
        };
        *at = ctx.now();
        *sent_revision = Some(revision);
        rpc::set_effects(ctx.audio().handle(), id, rows, revision)
    }

    pub(super) fn effect_change(
        &mut self,
        effect_id: &str,
        coalesced: bool,
        ctx: &mut RootCtx<'_>,
        change: impl FnOnce(&mut EffectRow),
    ) -> Task<Message> {
        let Some((id, mut rows)) = self.effect_base(ctx) else {
            return Task::none();
        };
        let Some(row) = rows.iter_mut().find(|row| row.id == effect_id) else {
            return Task::none();
        };
        change(row);
        self.effect_publish(id, rows, coalesced, ctx)
    }

    pub(super) fn effect_remove(
        &mut self,
        effect_id: &str,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((id, mut rows)) = self.effect_base(ctx) else {
            return Task::none();
        };
        let Some(index) = rows.iter().position(|row| row.id == effect_id) else {
            return Task::none();
        };
        let removed = rows.remove(index);
        if self.inspector_state.open_effect.as_deref() == Some(removed.id.as_str()) {
            self.inspector_state.open_effect = None;
        }
        self.effect_publish(id, rows, false, ctx)
    }

    pub(super) fn effect_parameter(
        &mut self,
        effect_id: &str,
        name: &'static str,
        value: f64,
        coalesced: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.effect_change(effect_id, coalesced, ctx, |row| {
            let _changed = effects::set_parameter(row, name, value);
        })
    }

    pub(super) fn effect_preset(
        &mut self,
        effect_id: &str,
        preset: &'static str,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(values) = effects::compressor_preset(preset) else {
            return Task::none();
        };
        self.effect_change(effect_id, false, ctx, |row| {
            if row.kind == EffectKind::Compressor {
                row.parameters = values;
            }
        })
    }

    pub(super) fn effect_history(&mut self, redo: bool, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((id, revision, can_undo, can_redo)) = self.selected_channel(ctx).map(|channel| {
            (
                channel.id.as_str().to_owned(),
                channel.effects_revision,
                channel.can_undo,
                channel.can_redo,
            )
        }) else {
            return Task::none();
        };
        if (redo && !can_redo) || (!redo && !can_undo) {
            return Task::none();
        }
        self.inspector_state.effects = None;
        rpc::effect_history(ctx.audio().handle(), &id, revision, redo)
    }

    pub(super) fn set_limiter(
        &mut self,
        value: Option<LimiterDraft>,
        coalesced: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(id) = self.selected_output(ctx) else {
            return Task::none();
        };
        match value {
            Some(value) if coalesced => {
                self.inspector_state.limiter_graph =
                    Some(GraphValues::limiter(Some(value.ceiling_dbtp)));
                let first_dirty_at = self
                    .inspector_state
                    .limiter
                    .as_ref()
                    .filter(|(pending_id, _, _, dirty)| pending_id == &id && *dirty)
                    .map_or_else(|| ctx.now(), |(_, _, at, _)| *at);
                self.inspector_state.limiter = Some((id, value, first_dirty_at, true));
                Task::none()
            }
            Some(value) => {
                self.inspector_state.limiter_graph =
                    Some(GraphValues::limiter(Some(value.ceiling_dbtp)));
                self.inspector_state.limiter = Some((id.clone(), value, ctx.now(), false)); // clone: pending and call independently own the id.
                rpc::limiter(ctx.audio().handle(), &id, Some(value))
            }
            None => {
                self.inspector_state.limiter = None;
                self.inspector_state.limiter_graph = Some(GraphValues::limiter(None));
                rpc::limiter(ctx.audio().handle(), &id, None)
            }
        }
    }

    pub(super) fn limiter_graph_event(
        &mut self,
        event: GraphEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            GraphEvent::Edited(edits) => edits
                .into_iter()
                .find(|edit| edit.key == "ceilingDbtp")
                .map_or_else(Task::none, |edit| {
                    self.edit_limiter_ceiling(edit.value, true, ctx)
                }),
            GraphEvent::Reset { edit, .. } if edit.key == "ceilingDbtp" => {
                self.edit_limiter_ceiling(edit.value, false, ctx)
            }
            GraphEvent::Reset { .. } | GraphEvent::Pressed { .. } => Task::none(),
            GraphEvent::Released => self.flush_limiter_graph(ctx),
        }
    }

    fn edit_limiter_ceiling(
        &mut self,
        ceiling_dbtp: f64,
        coalesced: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(id) = self.selected_output(ctx) else {
            return Task::none();
        };
        let model = ctx
            .audio()
            .model()
            .mixes
            .iter()
            .find(|row| row.id.as_str() == id)
            .and_then(|row| row.limiter.as_ref());
        let mut value = self.shown_limiter(&id, model).unwrap_or_default();
        value.ceiling_dbtp = ceiling_dbtp;
        self.set_limiter(Some(value), coalesced, ctx)
    }

    fn flush_limiter_graph(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some((id, value, at, dirty)) = self.inspector_state.limiter.as_mut() else {
            return Task::none();
        };
        if !*dirty {
            return Task::none();
        }
        *dirty = false;
        *at = ctx.now();
        rpc::limiter(ctx.audio().handle(), id, Some(*value))
    }

    pub(super) fn set_loudness(
        &mut self,
        value: LoudnessDraft,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(id) = self.selected_output(ctx) else {
            return Task::none();
        };
        self.inspector_state.loudness = Some((id.clone(), value, ctx.now())); // clone: pending and call independently own the id.
        rpc::loudness(ctx.audio().handle(), &id, value)
    }
}
