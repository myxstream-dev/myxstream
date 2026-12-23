//! Audio Desk deadlines and presentation of the newest realtime feeds.

use iced::Task;
use myxstream_ipc::dto::audio::target::LevelSource;
use myxstream_widgets::audio::{SignalHistory, unit_db};

use super::{AudioDesk, MUTE_GUARD, Message};
use crate::app::{RootCtx, Workspace};
use crate::vm::meters::PRESENTATION_INTERVAL;

/// The in-scope limiter estimate used by both its GR meter and history. The
/// frozen protocol has no limiter-reduction telemetry.
pub(super) fn limiter_history_levels(
    peak_dbfs: f32,
    ceiling_dbfs: Option<f32>,
) -> (f32, Option<f32>) {
    let reduction = ceiling_dbfs.map(|ceiling| (peak_dbfs - ceiling).max(0.0));
    (reduction.map_or(peak_dbfs, |db| peak_dbfs - db), reduction)
}

impl AudioDesk {
    /// Drops every presented realtime value when the audio link is down.
    /// The structural mirror deliberately survives disconnect,
    /// but stale meter values must not masquerade as live data.
    pub(super) fn clear_meter_presentation(&mut self) {
        self.ui.meters.clear();
        self.ui.set_ducking(Vec::new());
        self.ui.loudness.clear();
        self.ui.effect_reduction.clear();
        self.ui.scope.clear();
        self.channel_histories.clear();
        self.output_histories.clear();
        self.presented_at = None;
    }

    // ---- timers -------------------------------------------------------

    /// Asks the root for the earliest deadline the desk needs, or cancels
    /// it; asked again only when it changes.
    pub(super) fn schedule(&mut self, ctx: &mut RootCtx<'_>) {
        let now = ctx.now();
        let presentation = (ctx.workspace() == Workspace::Audio
            && (ctx.audio().meters_mut().is_dirty() || ctx.audio().scope_mut().is_dirty()))
        .then(|| {
            self.presented_at
                .map_or(now, |at| (at + PRESENTATION_INTERVAL).max(now))
        });
        let next = [
            self.flush.deadline().map(tokio::time::Instant::into_std),
            self.writes.deadline().map(tokio::time::Instant::into_std),
            self.echo.deadline().map(tokio::time::Instant::into_std),
            self.pending_mutes
                .values()
                .map(|pending| pending.at + MUTE_GUARD)
                .min(),
            self.inspector_deadline(),
            presentation,
        ]
        .into_iter()
        .flatten()
        .min();
        if next != self.scheduled {
            self.scheduled = next;
            ctx.schedule_audio_tick(next);
        }
    }

    /// The root deadline fired: flush and space the level writes, expire
    /// the echo and mute guards, present a waiting meter frame.
    pub(super) fn tick(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        // The root dropped the deadline it fired.
        self.scheduled = None;
        let now = ctx.now();
        let mut tasks = Vec::new();
        if let Some(dispatch) = self.flush.poll(now.into()) {
            tasks.push(self.queue_write(dispatch, ctx));
        }
        for ready in self.writes.poll(now.into()) {
            tasks.push(Self::write(ready, ctx));
        }
        let mut changed = self.echo.expire(now.into());
        let before = self.pending_mutes.len();
        self.pending_mutes
            .retain(|_, pending| now.saturating_duration_since(pending.at) < MUTE_GUARD);
        changed |= self.pending_mutes.len() != before;
        if changed {
            self.rebuild(ctx);
        }
        self.present_meters(ctx);
        tasks.extend(self.inspector_tick(now, ctx));
        Task::batch(tasks)
    }

    /// The 50 ms presentation clock: drain the newest
    /// frame once its interval has passed, while the Audio desk is shown.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "protocol-bounded dB readings fit the graph's f32 presentation cache"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one presentation transaction keeps all caches on the same drained frame"
    )]
    fn present_meters(&mut self, ctx: &mut RootCtx<'_>) {
        let now = ctx.now();
        if ctx.workspace() != Workspace::Audio
            || self
                .presented_at
                .is_some_and(|at| now < at + PRESENTATION_INTERVAL)
        {
            return;
        }
        // The Scope's slices are presented on the same clock; the
        // cell's reserve hides the batching.
        let scope = ctx.audio().scope_mut();
        let scope_arrived = scope.take_dirty();
        if scope_arrived {
            self.ui.scope = scope
                .feeds()
                .map(|(key, feed)| (key.clone(), feed)) // clone: the presentation cache owns its keys.
                .collect();
        }
        let Some(frame) = ctx.audio().meters_mut().drain(now.into(), |_| false) else {
            if scope_arrived {
                self.presented_at = Some(now);
                self.reapply_meters();
            }
            return;
        };
        self.presented_at = Some(now);
        let refresh_ducking = self.ui.set_ducking(frame.ducking);
        let had_levels = !self.ui.meters.is_empty();
        self.ui.meters.clear();
        self.ui.loudness.clear();
        self.ui.effect_reduction.clear();
        for presented in frame.readings {
            let source = presented.reading.source();
            if let Some(meter) = presented.meter {
                if matches!(
                    source,
                    LevelSource::Input { .. }
                        | LevelSource::Output { .. }
                        | LevelSource::Mix { .. }
                ) {
                    self.ui.meters.insert(source.clone(), meter); // clone: the projection owns the key.
                }
                match source {
                    LevelSource::InputPreFader { channel_id } => {
                        let dbfs = unit_db(meter.rms);
                        let peak_dbfs = unit_db(meter.peak);
                        if let Some(history) = self.channel_histories.get_mut(channel_id.as_str()) {
                            history.push_at(now, Some(peak_dbfs), Some(dbfs), None);
                        } else {
                            let mut history = SignalHistory::default();
                            history.push_at(now, Some(peak_dbfs), Some(dbfs), None);
                            self.channel_histories
                                .insert(channel_id.as_str().to_owned(), history);
                        }
                    }
                    LevelSource::Output { mix_id } => {
                        let peak_dbfs = unit_db(meter.peak);
                        let ceiling = ctx
                            .audio()
                            .model()
                            .mixes
                            .iter()
                            .find(|mix| mix.id.as_str() == mix_id.as_str())
                            .and_then(|mix| mix.limiter.as_ref())
                            .filter(|limiter| limiter.enabled)
                            .map(|limiter| limiter.ceiling_dbtp.get() as f32);
                        let (output_dbfs, reduction) = limiter_history_levels(peak_dbfs, ceiling);
                        if let Some(history) = self.output_histories.get_mut(mix_id.as_str()) {
                            history.push_at(now, Some(peak_dbfs), Some(output_dbfs), reduction);
                        } else {
                            let mut history = SignalHistory::default();
                            history.push_at(now, Some(peak_dbfs), Some(output_dbfs), reduction);
                            self.output_histories
                                .insert(mix_id.as_str().to_owned(), history);
                        }
                    }
                    _ => {}
                }
            }
            if let (LevelSource::Output { mix_id }, Some(reading)) =
                (source, presented.reading.loudness())
            {
                self.ui
                    .loudness
                    .insert(mix_id.as_str().to_owned(), reading.clone()); // clone: the loudness cache owns the typed reading.
            }
            if let (
                LevelSource::Effect {
                    channel_id,
                    effect_id,
                },
                Some((reduction, available)),
            ) = (source, presented.reading.effect_telemetry())
            {
                self.ui.effect_reduction.insert(
                    (
                        channel_id.as_str().to_owned(),
                        effect_id.as_str().to_owned(),
                    ),
                    (reduction.get(), available),
                );
                if available
                    && let Some(history) = self.channel_histories.get_mut(channel_id.as_str())
                {
                    history.set_latest_gain_reduction(now, reduction.get() as f32);
                }
            }
        }
        // Telemetry can advance without changing a silent matrix. A pending
        // mute keeps the full pass, so a mute in flight is never skipped.
        if scope_arrived
            || had_levels
            || !self.ui.meters.is_empty()
            || refresh_ducking
            || !self.pending_mutes.is_empty()
        {
            self.reapply_meters();
        }
    }
}
