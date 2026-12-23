//! The Volume dial's live level. The provider owns the
//! face: it subscribes to exactly one measured level per shown Volume dial
//! through `HostCapabilities::audio().level(target)` (a narrow
//! subscription; deckd's peer filters audiod's levels to those nodes), runs
//! the display ballistics, quantises to at most [`LEVEL_STEPS`] steps, and
//! presents a face again only when its quantised level changes. deckd's
//! level gate is the one rate cap (30 Hz per deck). Keys never show a live
//! level, and no image is pushed per frame: the renderer draws the face
//! from these typed fields.
//!
//! audiod sends a level only when it changes, so the release does not wait
//! for the next measurement: while any dial shows more than its last
//! measured level, one provider timer ticks at the level rate and decays
//! it, and the timer stops once every dial has settled.

use std::{collections::HashMap, time::Duration};

use myxstream_actions::{
    ContextId, Controller, capabilities::LevelTarget, presentation::LEVEL_STEPS,
};
use serde_json::Value;
use tokio::{task::AbortHandle, time::Instant};

use super::{Actor, Request, services::AUDIO_TIMEOUT};
use crate::manifests::ActionKind;

/// Release: at most 0.06 of full scale per 50 ms (the display envelope).
const RELEASE_PER_SECOND: f32 = 0.06 / 0.05;
/// The release tick: the level rate, 1/30 s, deckd's level gate period.
pub(crate) const LEVEL_TICK: Duration = Duration::from_micros(33_334);
/// The first wait before re-subscribing an ended stream; doubled per
/// consecutive end, up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_millis(500);
/// The longest wait between re-subscriptions.
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Display ballistics: immediate attack, bounded release.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Ballistics {
    /// The level shown and when it was last brought up to date.
    shown: Option<(f32, Instant)>,
    /// The last measured level, in `0…=1`.
    measured: f32,
}

impl Ballistics {
    /// The displayed level after a measured RMS at `now`, in `0…=1`.
    pub(crate) fn measure(&mut self, rms: f32, now: Instant) -> f32 {
        let was_settled = self.shown.is_some_and(|(shown, _)| shown <= self.measured);
        self.measured = if rms.is_finite() {
            rms.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if was_settled
            && let Some((shown, at)) = self.shown
            && self.measured < shown
        {
            // A change-only source proves the old measurement held until no
            // earlier than one level tick before this lower measurement.
            let earliest_release = now.checked_sub(LEVEL_TICK).unwrap_or(now);
            self.shown = Some((shown, at.max(earliest_release)));
        }
        self.advance(now)
    }

    /// The displayed level at `now`: it falls towards the last measured
    /// level at the release rate and never below it.
    pub(crate) fn advance(&mut self, now: Instant) -> f32 {
        let shown = match self.shown {
            Some((before, at)) if self.measured < before => {
                let elapsed = now.saturating_duration_since(at).as_secs_f32();
                self.measured.max(before - RELEASE_PER_SECOND * elapsed)
            }
            _ => self.measured,
        };
        self.shown = Some((shown, now));
        shown
    }

    /// Whether the shown level is still above the measured one.
    pub(crate) fn releasing(&self) -> bool {
        self.shown.is_some_and(|(shown, _)| shown > self.measured)
    }
}

/// A displayed level in quantised steps, `0…=LEVEL_STEPS`.
pub(crate) fn quantise(level: f32) -> u8 {
    let scaled = (level.clamp(0.0, 1.0) * f32::from(LEVEL_STEPS)).round();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is a rounded number within 0…=24"
    )]
    let step = scaled as u8;
    step.min(LEVEL_STEPS)
}

/// One Volume dial's subscription and what it shows.
#[derive(Debug)]
struct Subscription {
    token: u64,
    target: LevelTarget,
    stream: AbortHandle,
    ballistics: Ballistics,
    /// The step the face shows.
    shown: Option<u8>,
}

/// Every Volume dial's live level.
#[derive(Debug, Default)]
pub(crate) struct Levels {
    subscriptions: HashMap<ContextId, Subscription>,
    /// Consecutive stream ends per dial since its last frame (the
    /// re-subscription back-off).
    ends: HashMap<ContextId, u32>,
    next_token: u64,
    /// The armed release tick: its token and its timer task. `None` while
    /// every dial shows its measured level.
    tick: Option<(u64, AbortHandle)>,
}

/// The wait before the `ends`-th consecutive re-subscription.
pub(crate) fn retry_delay(ends: u32) -> Duration {
    let doublings = ends.saturating_sub(1).min(16);
    RETRY_FIRST
        .saturating_mul(1_u32 << doublings)
        .min(RETRY_MAX)
}

impl Levels {
    /// The quantised level `context` shows, if it has one.
    pub(crate) fn step(&self, context: &ContextId) -> Option<u8> {
        self.subscriptions
            .get(context)
            .and_then(|subscription| subscription.shown)
    }
}

/// The measured source of a Volume dial's target: an input channel, a mix
/// output, or a matrix send.
fn level_target(target: &serde_json::Map<String, Value>) -> Option<LevelTarget> {
    let text = |key: &str| target.get(key).and_then(Value::as_str).map(str::to_owned);
    match target.get("kind").and_then(Value::as_str)? {
        "input" => Some(LevelTarget::Input {
            channel_id: text("channelId")?,
        }),
        "output" => Some(LevelTarget::Output {
            mix_id: text("mixId")?,
        }),
        "mix" => Some(LevelTarget::Send {
            channel_id: text("channelId")?,
            mix_id: text("mixId")?,
        }),
        _ => None,
    }
}

impl Actor {
    /// Subscribes every shown Volume dial with a valid target while the
    /// audio peer is connected, and drops every other subscription
    /// (re-subscribing after a reconnect or a settings change).
    pub(super) fn resubscribe_levels(&mut self) {
        let connected = self.services.rows().connected;
        let mut wanted: Vec<(ContextId, LevelTarget)> = Vec::new();
        if connected {
            for (id, context) in &self.contexts {
                let settings = if context.kind == ActionKind::AudioVolume
                    && context.controller == Controller::Encoder
                {
                    Some(&context.settings)
                } else if context.kind == ActionKind::DialBank {
                    let children = context.composition_children();
                    let active = context
                        .memory
                        .active_child
                        .min(children.len().saturating_sub(1));
                    children
                        .get(active)
                        .filter(|child| child.kind == Some(ActionKind::AudioVolume))
                        .map(|child| &child.settings)
                } else {
                    None
                };
                let target = settings.and_then(|settings| {
                    settings
                        .settings()
                        .and_then(|settings| settings.get("target"))
                        .and_then(Value::as_object)
                        .and_then(level_target)
                });
                if let Some(target) = target {
                    // clone: the wanted list outlives the context borrow.
                    wanted.push((id.clone(), target));
                }
            }
        }
        self.levels
            .ends
            .retain(|id, _| wanted.iter().any(|(wanted, _)| wanted == id));
        self.levels.subscriptions.retain(|id, subscription| {
            let keep = wanted
                .iter()
                .any(|(wanted, target)| wanted == id && *target == subscription.target);
            if !keep {
                subscription.stream.abort();
            }
            keep
        });
        for (id, target) in wanted {
            if !self.levels.subscriptions.contains_key(&id) {
                self.subscribe_level(id, target);
            }
        }
        self.sync_level_tick();
    }

    /// Starts one level stream; its frames come back as [`Request::Level`].
    fn subscribe_level(&mut self, id: ContextId, target: LevelTarget) {
        self.levels.next_token = self.levels.next_token.wrapping_add(1);
        let token = self.levels.next_token;
        // clone: the stream task asks the audio capability itself.
        let services = self.services.clone();
        // clone: the stream task sends its frames back to the actor.
        let inbox = self.inbox.clone();
        // clone: the task names its context on every frame.
        let context = id.clone();
        // clone: the subscription remembers what it measures.
        let wanted = target.clone();
        let stream = self.tasks.spawn(async move {
            let subscribed =
                tokio::time::timeout(AUDIO_TIMEOUT, services.capabilities.audio().level(wanted))
                    .await;
            if let Ok(Ok(mut stream)) = subscribed {
                while let Some(Ok(frame)) =
                    std::future::poll_fn(|waker| stream.as_mut().poll_next(waker)).await
                {
                    // Frames are lossy: a full inbox drops one rather than
                    // holding the stream.
                    let _ = inbox.try_send(Request::Level {
                        // clone: each frame names its context.
                        context: context.clone(),
                        token,
                        rms: Some(frame.rms),
                    });
                }
            }
            let _ = inbox
                .send(Request::Level {
                    context,
                    token,
                    rms: None,
                })
                .await;
        });
        self.levels.subscriptions.insert(
            id,
            Subscription {
                token,
                target,
                stream,
                ballistics: Ballistics::default(),
                shown: None,
            },
        );
    }

    /// One frame, or the end of a stream (`None`).
    pub(super) fn on_level(&mut self, context: &ContextId, token: u64, rms: Option<f32>) {
        let current = self
            .levels
            .subscriptions
            .get(context)
            .is_some_and(|subscription| subscription.token == token);
        if !current {
            return;
        }
        let Some(rms) = rms else {
            // The stream ended (or never started): no level until the actor
            // subscribes again, after a back-off.
            self.levels.subscriptions.remove(context);
            self.sync_level_tick();
            self.present(context);
            let ends = self.levels.ends.entry(context.to_owned()).or_default();
            *ends = ends.saturating_add(1);
            let delay = retry_delay(*ends);
            // clone: the retry is sent back to the actor.
            let inbox = self.inbox.clone();
            let context = context.to_owned();
            self.tasks.spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = inbox.send(Request::LevelRetry { context }).await;
            });
            return;
        };
        self.levels.ends.remove(context);
        let now = Instant::now();
        let changed = self
            .levels
            .subscriptions
            .get_mut(context)
            .is_some_and(|subscription| {
                let step = quantise(subscription.ballistics.measure(rms, now));
                subscription.shown.replace(step) != Some(step)
            });
        self.sync_level_tick();
        if changed {
            self.present(context);
        }
    }

    /// The release tick: every dial still above its measured level decays
    /// to now, and a dial whose quantised step changed presents its face.
    pub(super) fn on_level_tick(&mut self, token: u64) {
        if self
            .levels
            .tick
            .as_ref()
            .is_none_or(|(armed, _)| *armed != token)
        {
            return;
        }
        self.levels.tick = None;
        let now = Instant::now();
        let mut changed = Vec::new();
        for (id, subscription) in &mut self.levels.subscriptions {
            if !subscription.ballistics.releasing() {
                continue;
            }
            let step = quantise(subscription.ballistics.advance(now));
            if subscription.shown.replace(step) != Some(step) {
                // clone: the context is presented after the subscriptions borrow ends.
                changed.push(id.clone());
            }
        }
        self.sync_level_tick();
        for id in &changed {
            self.present(id);
        }
    }

    /// Arms the release tick while any dial shows more than its measured
    /// level, and stops it once none does, so a steady level wakes nothing.
    fn sync_level_tick(&mut self) {
        let releasing = self
            .levels
            .subscriptions
            .values()
            .any(|subscription| subscription.ballistics.releasing());
        match (&self.levels.tick, releasing) {
            (None, true) => {
                let token = self.token();
                // clone: the tick is sent back to the actor.
                let inbox = self.inbox.clone();
                let tick = self.tasks.spawn(async move {
                    tokio::time::sleep(LEVEL_TICK).await;
                    let _ = inbox.send(Request::LevelTick { token }).await;
                });
                self.levels.tick = Some((token, tick));
            }
            (Some((_, tick)), false) => {
                tick.abort();
                self.levels.tick = None;
            }
            (Some(_), true) | (None, false) => {}
        }
    }

    /// A back-off ended: subscribe the dial again if it still wants a level
    /// and has none.
    pub(super) fn retry_level(&mut self, context: &ContextId) {
        if self.levels.ends.contains_key(context)
            && !self.levels.subscriptions.contains_key(context)
        {
            self.resubscribe_levels();
        }
    }
}

#[cfg(test)]
mod tests;
