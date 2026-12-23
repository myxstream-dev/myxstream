//! The root's side of the two daemon links: the typed mirrors the link events update (`crate::model`),
//! the handle of the current connection, the link's error text, and the
//! Control Desk's device selection, which is re-sent on every new deck
//! connection.
//!
//! The link workers have already filtered every event by the revision
//! rules, so the events are applied in order as they arrive.

use std::{collections::BTreeMap, sync::Arc};

use myxstream_ipc::client::{ClientError, Generation, Reason};
use myxstream_ipc::dto::audio::notifications::AudioNotification;
use myxstream_ipc::dto::deck::DeckdNotification;
use myxstream_ipc::dto::deck::authoring::AuthoringResult;
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::types::Id;

use crate::links::audio::{self, AudioEvent};
use crate::links::deck::{self, DeckEvent};
use crate::links::{
    AUDIO_CONNECTING, DECK_CONNECTING, DECK_NOT_RUNNING, audio_error_text, deck_error_text,
};
use crate::model::audio::AudioModel;
use crate::model::deck::DeckModel;
use crate::model::plugin::PluginModel;
use crate::vm::meters::{MeterSlot, ScopeSlot};

/// One link event inside a [`super::Message`].
///
/// iced requires `Message: Clone` (buttons and mouse areas clone the
/// message they emit), but a link event is not `Clone`: it carries a
/// connection handle and whole snapshots, and it must be applied exactly
/// once. The `Arc` makes the message cloneable without copying the event;
/// `update` takes the event back out. That always succeeds for a
/// subscription's output, which iced hands to `update` once and never
/// clones.
#[derive(Debug)]
pub struct LinkEvent<T>(Arc<T>);

impl<T> LinkEvent<T> {
    /// Wraps an event a link subscription yielded.
    #[must_use]
    pub fn new(event: T) -> Self {
        Self(Arc::new(event))
    }

    /// The event, when this is its only copy; `None` (and the event is not
    /// applied) when something cloned the message, which is a programming
    /// error logged here.
    pub(super) fn take(self) -> Option<T> {
        let taken = Arc::try_unwrap(self.0).ok();
        if taken.is_none() {
            tracing::error!("a link event was cloned before it was applied; it is dropped");
        }
        taken
    }
}

impl<T> Clone for LinkEvent<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0)) // clone: shares the one event, never copies it.
    }
}

/// What an audio event means for the root's connection state and toast.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AudioOutcome {
    /// Nothing visible changes at the root.
    None,
    /// A snapshot was applied: connected, error cleared.
    Synchronised,
    /// The connection failed or closed: disconnected, with this error.
    Unavailable(String),
}

/// The Audio Desk link's root state.
#[derive(Debug)]
pub struct AudioLinkState {
    handle: Option<audio::Handle>,
    /// Boxed: the mirror is large, and the root state is moved and held
    /// across awaits by the headless harness (`clippy::large_futures`).
    model: Box<AudioModel>,
    meters: MeterSlot,
    /// The Scope's `meter.scope` feeds.
    scope: ScopeSlot,
    /// The connection error text: "Connecting…" before
    /// the first answer, the not-running text while unavailable, empty
    /// after a snapshot, or a call's error.
    error: String,
}

impl Default for AudioLinkState {
    fn default() -> Self {
        Self {
            handle: None,
            model: Box::default(),
            meters: MeterSlot::default(),
            scope: ScopeSlot::default(),
            error: AUDIO_CONNECTING.to_owned(),
        }
    }
}

impl AudioLinkState {
    /// The current connection's handle for RPCs; `None` while disconnected
    /// (a call then fails at once with `NotRunning`).
    #[must_use]
    pub const fn handle(&self) -> Option<&audio::Handle> {
        self.handle.as_ref()
    }

    /// The mirror of audiod's state. While disconnected it keeps the last
    /// state.
    #[must_use]
    pub const fn model(&self) -> &AudioModel {
        &self.model
    }

    /// The mirror, for applying an RPC reply's entity
    /// ([`AudioModel::apply_reply`]).
    pub const fn model_mut(&mut self) -> &mut AudioModel {
        &mut self.model
    }

    /// The latest `meter.frame`, drained by the Audio Desk's presentation
    /// clock.
    pub const fn meters_mut(&mut self) -> &mut MeterSlot {
        &mut self.meters
    }

    /// The Scope's feeds as received.
    #[must_use]
    pub const fn scope(&self) -> &ScopeSlot {
        &self.scope
    }

    /// The Scope's feeds, read by the Audio Desk's presentation clock.
    pub const fn scope_mut(&mut self) -> &mut ScopeSlot {
        &mut self.scope
    }

    /// The link's error text.
    #[must_use]
    pub fn error(&self) -> &str {
        &self.error
    }

    pub(super) fn set_error(&mut self, text: &str) {
        text.clone_into(&mut self.error);
    }

    fn generation(&self) -> Generation {
        self.handle
            .as_ref()
            .map_or_else(Generation::default, audio::Handle::generation)
    }

    /// Applies one event in order.
    pub(super) fn apply(&mut self, event: AudioEvent) -> AudioOutcome {
        match event {
            AudioEvent::Connecting => {
                // The constructor's text.
                AUDIO_CONNECTING.clone_into(&mut self.error);
                AudioOutcome::None
            }
            AudioEvent::Connected(_, handle) => {
                self.handle = Some(handle);
                AudioOutcome::None
            }
            AudioEvent::Snapshot(snapshot) => {
                let generation = self.generation();
                self.model.replace(generation, *snapshot);
                AudioOutcome::Synchronised
            }
            AudioEvent::Notification(notification) => {
                match *notification {
                    AudioNotification::MeterFrame(frame) => self.meters.push(frame),
                    AudioNotification::MeterScope(frame) => self.scope.push(frame),
                    other => {
                        let _applied = self.model.apply(other);
                    }
                }
                AudioOutcome::None
            }
            // The link re-reads, or nothing is missing (`meter.frame`
            // frames are complete).
            AudioEvent::ResyncRequired(_) | AudioEvent::RealtimeDropped(_) => AudioOutcome::None,
            AudioEvent::Disconnected(reason) => {
                self.handle = None;
                self.meters.clear();
                self.scope.clear();
                AudioOutcome::Unavailable(unavailable_text(reason))
            }
        }
    }
}

/// After a `DaemonUnavailable`, every unavailability is the not-running text.
fn unavailable_text(reason: Reason) -> String {
    audio_error_text(&ClientError::DaemonUnavailable(reason))
}

/// The Control Desk link's root state.
#[derive(Debug)]
pub struct DeckLinkState {
    handle: Option<deck::Handle>,
    model: DeckModel,
    plugins: PluginModel,
    /// The device the Control Desk shows; it outlives connections.
    shown: Option<DeviceId>,
    /// The visible face screen's declared selected frame device. This is
    /// independent of `shown`, whose authoring state remains cached off-screen.
    frame_interest: Option<DeviceId>,
    /// The connection error text.
    error: String,
    /// The shown device's authoring view exhausted its one bounded retry.
    authoring_failed: bool,
    /// Acknowledged editor changes awaiting their subscription echo.
    editor_replies: BTreeMap<DeviceId, BTreeMap<Option<Id>, AuthoringResult>>,
}

impl Default for DeckLinkState {
    fn default() -> Self {
        Self {
            handle: None,
            model: DeckModel::default(),
            plugins: PluginModel::default(),
            shown: None,
            frame_interest: None,
            error: DECK_CONNECTING.to_owned(),
            authoring_failed: false,
            editor_replies: BTreeMap::new(),
        }
    }
}

impl DeckLinkState {
    /// The current connection's handle for RPCs; `None` while disconnected.
    #[must_use]
    pub const fn handle(&self) -> Option<&deck::Handle> {
        self.handle.as_ref()
    }

    /// The mirror of deckd's state; empty while disconnected.
    #[must_use]
    pub const fn model(&self) -> &DeckModel {
        &self.model
    }

    /// The mirror, for applying an RPC reply's entity.
    pub const fn model_mut(&mut self) -> &mut DeckModel {
        &mut self.model
    }

    /// The newest known content digest, including accepted editor writes
    /// whose subscription echo is still outstanding.
    pub(crate) fn latest_authoring_head(
        &self,
        device: &DeviceId,
    ) -> Option<&myxstream_ipc::dto::deck::common::AuthoringHead> {
        self.editor_replies
            .get(device)
            .into_iter()
            .flat_map(|replies| replies.values().map(|result| &result.head))
            .chain(self.model.head(device))
            .max_by_key(|head| head.catalog_revision)
    }

    pub(crate) fn remember_editor_reply(
        &mut self,
        connection: Generation,
        result: AuthoringResult,
    ) {
        if connection != self.generation() || !result.changed {
            return;
        }
        // clone: the cached reply retains its own device and profile ids.
        let replies = self
            .editor_replies
            .entry(result.head.device_id.clone()) // clone: the cache keys the reply by its deck.
            .or_default();
        let profile = result
            .profiles
            .as_slice()
            .first()
            .map(|profile| profile.parts().id.clone()); // clone: the cache keys the reply by its changed profile.
        if replies
            .get(&profile)
            .is_none_or(|held| held.revision < result.revision)
        {
            replies.insert(profile, result);
        }
        self.retire_editor_replies();
    }

    /// A mutation departing the editor needs the accepted content and
    /// expected revision even when the normal echo has yet to arrive.
    pub(crate) fn project_editor_replies(&mut self) {
        self.retire_editor_replies();
        let Some(replies) = self
            .shown
            .as_ref()
            .and_then(|shown| self.editor_replies.remove(shown))
        else {
            return;
        };
        let mut replies: Vec<_> = replies.into_values().collect();
        replies.sort_by_key(|result| result.revision);
        for reply in replies {
            self.model.apply_authoring_result(self.generation(), reply);
        }
    }

    fn retire_editor_replies(&mut self) {
        self.editor_replies.retain(|device, replies| {
            let Some(view) = self.model.authoring.get(device) else {
                return false;
            };
            replies.retain(|profile, reply| {
                profile
                    .as_ref()
                    .and_then(|id| view.profile_revision(id))
                    .unwrap_or(view.revision)
                    < reply.revision
            });
            !replies.is_empty()
        });
    }

    /// The installed inventory and action catalogue.
    #[must_use]
    pub const fn plugins(&self) -> &PluginModel {
        &self.plugins
    }

    /// The device the Control Desk shows.
    #[must_use]
    pub const fn shown(&self) -> Option<&DeviceId> {
        self.shown.as_ref()
    }

    /// The link's error text (the Control Desk footer status).
    #[must_use]
    pub fn error(&self) -> &str {
        &self.error
    }

    /// Whether the shown authoring view exhausted the link's bounded retry.
    #[must_use]
    pub const fn authoring_failed(&self) -> bool {
        self.authoring_failed
    }

    /// Shows `device` (or none): recorded, and sent on the current
    /// connection when there is one. A selection made while disconnected
    /// is sent when the link connects ([`DeckEvent::Connected`]).
    pub fn show_device(&mut self, device: Option<DeviceId>) {
        // clone: the selection is kept and also sent.
        self.shown.clone_from(&device);
        if std::mem::take(&mut self.authoring_failed) {
            self.error.clear();
        }
        if let Some(handle) = &self.handle {
            send_selection(handle, device);
        }
    }

    /// Selects scrolling and level frames only while a screen which paints
    /// deck faces is visible. A new connection receives the retained value
    /// in `apply`.
    pub fn select_frames(&mut self, device: Option<DeviceId>) {
        if self.frame_interest == device {
            return;
        }
        self.frame_interest.clone_from(&device);
        if let Some(handle) = &self.handle {
            send_frame_interest(handle, device);
        }
    }

    /// Selects another deck after discarding its cached authoring and faces,
    /// so the Control Desk cannot expose an older front during the bounded
    /// visual hand-over.
    pub fn show_fresh_device(&mut self, device: DeviceId) {
        self.model.authoring.remove(&device);
        self.model.faces.remove(&device);
        self.shown = Some(device.clone()); // clone: the link and request both own the selection.
        if std::mem::take(&mut self.authoring_failed) {
            self.error.clear();
        }
        if let Some(handle) = &self.handle {
            send_fresh_selection(handle, device);
        }
    }

    fn generation(&self) -> Generation {
        self.handle
            .as_ref()
            .map_or_else(Generation::default, deck::Handle::generation)
    }

    /// Applies one event in order.
    pub(super) fn apply(&mut self, event: DeckEvent) {
        match event {
            DeckEvent::Connecting => DECK_CONNECTING.clone_into(&mut self.error),
            DeckEvent::Connected(_, handle) => {
                // A selection queued on the previous handle after the link
                // dropped was discarded as stale: send the current one on
                // the new connection (`DeckEvent::Connected`).
                send_selection(&handle, self.shown.clone()); // clone: the selection is kept.
                send_frame_interest(&handle, self.frame_interest.clone()); // clone: the interest is retained across reconnects.
                self.handle = Some(handle);
            }
            DeckEvent::Snapshot(snapshot) => {
                let generation = self.generation();
                self.model.replace(generation, *snapshot);
                if !self.authoring_failed {
                    self.error.clear();
                }
            }
            DeckEvent::Authoring { state, .. } => {
                let _changed = self.model.apply_authoring(*state);
                self.retire_editor_replies();
                if std::mem::take(&mut self.authoring_failed) {
                    self.error.clear();
                }
            }
            DeckEvent::PluginSnapshot(snapshot) => {
                self.plugins.replace(*snapshot);
            }
            DeckEvent::ActionCatalog(catalog) => self.plugins.set_catalog(*catalog),
            DeckEvent::IconPacks(packs) => self.model.set_icon_packs(*packs),
            DeckEvent::Frames(frames) => self.model.apply_frames(*frames),
            DeckEvent::Notification(notification) => match *notification {
                DeckdNotification::Deck(core) => {
                    let _applied = self.model.apply(core);
                }
                DeckdNotification::Plugin(_) => {}
            },
            DeckEvent::ReadFailed(read, error) => {
                tracing::debug!(?read, %error, "Control Desk read failed");
                if read == deck::Read::Authoring {
                    self.authoring_failed = true;
                }
                self.error = deck_error_text(&error);
                if read == deck::Read::Plugins {
                    // clone: the Control Desk and Plugins each retain the refusal.
                    self.plugins.error = Some(self.error.clone());
                }
            }
            DeckEvent::BusyPresses { .. }
            | DeckEvent::ResyncRequired(_)
            | DeckEvent::RealtimeDropped(_) => {}
            // The root hands this to the Property Inspector actor, which
            // ends any session as `connection-lost` (`app.rs`).
            DeckEvent::InspectorMustClose(reason) => {
                tracing::debug!(?reason, "Property Inspector session must close");
            }
            DeckEvent::Disconnected(reason) => {
                tracing::debug!(%reason, "Control Desk link unavailable");
                self.handle = None;
                self.editor_replies.clear();
                self.model.clear();
                self.plugins.clear();
                self.authoring_failed = false;
                DECK_NOT_RUNNING.clone_into(&mut self.error);
            }
        }
    }
}

/// Sends the selection; a full command queue is logged (the commands are
/// idempotent, and the next connection sends the selection again).
fn send_selection(handle: &deck::Handle, device: Option<DeviceId>) {
    if !handle.show_device(device) {
        tracing::debug!("Control Desk command queue full; the device selection was not sent");
    }
}

fn send_fresh_selection(handle: &deck::Handle, device: DeviceId) {
    if !handle.refresh_device(device) {
        tracing::debug!("Control Desk command queue full; the fresh device selection was not sent");
    }
}

fn send_frame_interest(handle: &deck::Handle, device: Option<DeviceId>) {
    if !handle.select_frames(device) {
        tracing::debug!("Control Desk command queue full; frame interest was not sent");
    }
}

#[cfg(test)]
mod impl_tests;
