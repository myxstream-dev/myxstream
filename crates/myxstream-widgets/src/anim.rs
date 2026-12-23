//! Tweens for the colour and thumb transitions.
//!
//! A [`Tween`] wraps `iced::Animation`: linear, its duration taken from
//! [`Motion`], and zero under reduced motion. The view subscribes to
//! `window::frames()` only while a tween is active, so an idle window
//! requests no frames.

use std::time::Duration;

use iced::animation::Easing;
use iced::time::Instant;
use iced::{Animation, Subscription, window};

use crate::theme::Motion;

/// One animated scalar (a colour mix or thumb position), app-owned.
///
/// The motion preference is read at every [`Tween::start`], so switching
/// reduced motion on applies to tweens that already exist.
#[derive(Debug, Clone)]
pub struct Tween {
    animation: Animation<bool>,
    from: f32,
    to: f32,
    /// The current run has zero duration: it settled when it started.
    settled: bool,
}

impl Tween {
    /// A tween resting at `value`.
    #[must_use]
    pub fn new(value: f32) -> Self {
        Self {
            animation: Animation::new(true),
            from: value,
            to: value,
            settled: true,
        }
    }

    /// Animates from the current value to `target` over `duration_ms`, or
    /// jumps there at once under reduced motion.
    pub fn start(&mut self, target: f32, at: Instant, duration_ms: u64, motion: Motion) {
        let duration = motion.duration(duration_ms);
        self.from = self.value(at);
        self.to = target;
        self.settled = duration == 0;
        self.animation = if self.settled {
            Animation::new(true)
        } else {
            Animation::new(false)
                .easing(Easing::Linear)
                .duration(Duration::from_millis(duration))
                .go(true, at)
        };
    }

    #[must_use]
    pub fn value(&self, at: Instant) -> f32 {
        if self.settled {
            self.to
        } else {
            self.animation.interpolate(self.from, self.to, at)
        }
    }

    #[must_use]
    pub fn is_active(&self, at: Instant) -> bool {
        !self.settled && self.animation.is_animating(at)
    }

    /// Requests redraw timestamps only while interpolation is active.
    pub fn frames(&self, at: Instant) -> Subscription<Instant> {
        if self.is_active(at) {
            window::frames()
        } else {
            Subscription::none()
        }
    }
}

#[cfg(test)]
mod tests;
