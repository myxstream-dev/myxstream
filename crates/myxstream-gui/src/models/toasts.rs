//! Window-wide notifications.
//!
//! Every screen publishes into this model and the shell owns the only toast
//! view. Newest notifications are first, ordinary notifications expire after
//! six seconds, and persistent service failures remain until cleared.

use std::time::{Duration, Instant};

pub const TOAST_LIFETIME: Duration = Duration::from_millis(6000);
pub const AUDIO_TOAST_TITLE: &str = "Audio daemon";
pub const AUDIO_UNAVAILABLE: &str = "audiod unavailable";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notification {
    pub source: String,
    pub title: String,
    pub text: String,
    pub severity: Severity,
    pub since: Instant,
    pub generation: u64,
    pub persistent: bool,
}

impl Notification {
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        (!self.persistent).then_some(self.since + TOAST_LIFETIME)
    }
}

pub type AudioErrorToast = Notification;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Toasts {
    visible: Vec<Notification>,
    generation: u64,
}

impl Toasts {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn contains_source(&self, source: &str) -> bool {
        self.visible.iter().any(|item| item.source == source)
    }

    #[must_use]
    pub fn source_is_error(&self, source: &str) -> bool {
        self.visible
            .iter()
            .any(|item| item.source == source && item.severity == Severity::Error)
    }

    #[must_use]
    pub fn visible(&self) -> &[Notification] {
        &self.visible
    }

    #[must_use]
    pub fn audio_error(&self) -> Option<&AudioErrorToast> {
        self.visible.iter().find(|item| item.source == "audio")
    }

    #[must_use]
    pub fn last_error(&self) -> &'static str {
        ""
    }

    pub fn notify(
        &mut self,
        source: impl Into<String>,
        title: impl Into<String>,
        text: impl Into<String>,
        severity: Severity,
        persistent: bool,
        now: Instant,
    ) -> Option<Instant> {
        let source = source.into();
        let title = title.into();
        let text = text.into();
        if self.visible.iter().any(|item| {
            item.source == source
                && item.title == title
                && item.text == text
                && item.severity == severity
                && item.persistent == persistent
        }) {
            return self.next_deadline();
        }
        self.visible.retain(|item| item.source != source);
        if text.is_empty() {
            return self.next_deadline();
        }
        self.generation = self.generation.wrapping_add(1);
        self.visible.insert(
            0,
            Notification {
                source,
                title,
                text,
                severity,
                since: now,
                generation: self.generation,
                persistent,
            },
        );
        self.next_deadline()
    }

    pub fn audio_error_changed(&mut self, text: &str, now: Instant) -> Option<Instant> {
        self.notify(
            "audio",
            AUDIO_TOAST_TITLE,
            text,
            Severity::Error,
            text == AUDIO_UNAVAILABLE,
            now,
        )
    }

    pub fn audio_connected(&mut self, connected: bool) {
        if connected {
            self.visible.retain(|item| item.source != "audio");
        } else if let Some(item) = self.visible.iter_mut().find(|item| item.source == "audio") {
            // A link-level failure is a condition, not a transient event. The
            // text is intentionally allowed to stay specific (refused,
            // incompatible, and so on) while its lifetime follows the
            // connection state.
            item.persistent = true;
        }
    }

    pub fn dismissed(&mut self, generation: u64) {
        self.visible.retain(|item| item.generation != generation);
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.visible.len();
        self.visible
            .retain(|item| item.deadline().is_none_or(|deadline| now < deadline));
        self.visible.len() != before
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.visible.iter().filter_map(Notification::deadline).min()
    }

    #[must_use]
    pub const fn footer_activity(&self, _audio_connected: bool) -> &'static str {
        ""
    }
}

#[cfg(test)]
mod tests;
