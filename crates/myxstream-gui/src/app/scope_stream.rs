//! The Audio Desk's Scope stream.
//!
//! The desk's connection subscribes to `scope` and selects the routed
//! cells' `mix` sources only while the Audio Desk is shown with Enhanced
//! effects on, the effect Scope and Reduce motion off. It selects again
//! when the routes change, and unselects and unsubscribes the moment any
//! condition stops holding. A new connection starts unsubscribed, so a
//! reconnect subscribes and selects again. The root asks after every
//! update; nothing is sent while nothing changed or while a change is in
//! flight.

use std::time::{Duration, Instant};

use myxstream_ipc::client::{ClientError, Generation, SystemSubscribe, SystemUnsubscribe};
use myxstream_ipc::dto::audio::Topic;
use myxstream_ipc::dto::audio::meter::{self, SelectParams};
use myxstream_ipc::dto::audio::model::Route;
use myxstream_ipc::dto::audio::target::{LevelSource, SourceOf};
use myxstream_ipc::dto::audio::values::TargetId;
use myxstream_ipc::dto::system::{SubscriptionSet, TopicsParams};
use myxstream_ipc::types::UniqueVec;
use myxstream_store::app_settings::{EnhancedEffect, PresentationSettings};

use crate::links::audio::Handle;
use crate::model::audio::AudioModel;

/// `meter.select`'s bound (`maxLevelSelection`),
/// which is also the route cap.
const MAX_SOURCES: usize = 64;

/// The ordered mix sources whose sends the Scope draws.
pub(super) type Routes = Vec<LevelSource>;

/// The routes the desk wants streamed, or `None` while the Scope is not
/// shown.
pub(super) fn wanted(
    shown: bool,
    prefs: PresentationSettings,
    model: &AudioModel,
) -> Option<&[Route]> {
    (shown
        && prefs.enhanced_effects
        && !prefs.reduced_motion
        && prefs.enhanced_effect == EnhancedEffect::Scope)
        .then_some(model.routes.as_slice())
}

/// One change to the connection's scope state.
#[derive(Debug)]
pub(super) enum Change {
    /// Subscribe to `scope`, then select these routes.
    Start(Routes),
    /// Select these routes instead.
    Select(Routes),
    /// Unselect, then unsubscribe from `scope`.
    Stop,
}

impl Change {
    pub(super) fn sources(&self) -> &[LevelSource] {
        match self {
            Self::Start(routes) | Self::Select(routes) => routes,
            Self::Stop => &[],
        }
    }
}

/// How long a failed change waits before it is sent again.
const RETRY_AFTER: Duration = Duration::from_secs(1);

/// What a connection is known to have.
#[derive(Debug, PartialEq)]
enum Applied {
    /// The routes selected (`None`: not subscribed).
    Known(Option<Routes>),
    /// A change failed part way: the connection's state is not known.
    Unknown,
}

/// The connection's scope state: what is applied, and the one change in
/// flight. A change is recorded as applied only when its answer is `Ok`;
/// only one change is in flight, and the next sync after its answer sends
/// whatever is wanted then, so changes never overtake each other.
#[derive(Debug, Default)]
pub(super) struct ScopeStream {
    applied: Option<(Generation, Applied)>,
    in_flight: Option<(Generation, Option<Routes>)>,
    retry_at: Option<Instant>,
}

impl ScopeStream {
    /// The change that brings the connection of `link` (its generation,
    /// `None` while there is no open connection) towards `wanted`; `None`
    /// when nothing is to be sent now: nothing changes, a change is in
    /// flight, or a failed change waits for its retry time.
    pub(super) fn sync(
        &mut self,
        link: Option<Generation>,
        wanted: Option<&[Route]>,
        now: Instant,
    ) -> Option<Change> {
        let Some(generation) = link else {
            *self = Self::default();
            return None;
        };
        if self
            .in_flight
            .as_ref()
            .is_some_and(|(flying, _)| *flying == generation)
        {
            return None;
        }
        if self.retry_at.is_some_and(|at| now < at) {
            return None;
        }
        let current = match &self.applied {
            Some((applied, state)) if *applied == generation => state,
            // A new connection starts unsubscribed.
            _ => &Applied::Known(None),
        };
        let Some(wanted) = wanted else {
            if matches!(current, Applied::Known(None)) {
                return None;
            }
            self.in_flight = Some((generation, None));
            return Some(Change::Stop);
        };
        let (wanted, _) = wanted.split_at(wanted.len().min(MAX_SOURCES));
        let subscribed = if let Applied::Known(Some(current)) = current {
            if current.len() == wanted.len()
                && current.iter().zip(wanted).all(|(source, route)| {
                    matches!(source, LevelSource::Mix { channel_id, mix_id }
                        if channel_id.as_str() == route.channel_id.as_str()
                            && mix_id.as_str() == route.mix_id.as_str())
                })
            {
                return None;
            }
            true
        } else {
            false
        };
        let routes: Routes = wanted
            .iter()
            .map(|route| LevelSource::Mix {
                channel_id: TargetId::from(&route.channel_id),
                mix_id: TargetId::from(&route.mix_id),
            })
            .collect();
        // clone: the request and the in-flight record each own the selection.
        self.in_flight = Some((generation, Some(routes.clone())));
        Some(if subscribed {
            Change::Select(routes)
        } else {
            Change::Start(routes)
        })
    }

    /// The in-flight change of `generation` was answered. `Ok` records it
    /// as applied; a failure leaves the connection's state unknown and
    /// sends the change again after [`RETRY_AFTER`]. An answer for an
    /// older connection is dropped.
    pub(super) fn finished(&mut self, generation: Generation, ok: bool, now: Instant) {
        let Some((flying, routes)) = self.in_flight.take() else {
            return;
        };
        if flying != generation {
            self.in_flight = Some((flying, routes));
            return;
        }
        if ok {
            self.applied = Some((generation, Applied::Known(routes)));
            self.retry_at = None;
        } else {
            self.applied = Some((generation, Applied::Unknown));
            self.retry_at = Some(now + RETRY_AFTER);
        }
    }
}

/// `meter.select {sources}` for `routes`' `mix` sources.
fn select_params(routes: Routes) -> Result<SelectParams, String> {
    let sources = routes
        .into_iter()
        .map(|source| SourceOf::new(source).ok_or_else(|| String::from("not a selectable source")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SelectParams {
        sources: UniqueVec::new(sources).map_err(|error| format!("{error:?}"))?,
    })
}

fn topics() -> Result<TopicsParams<Topic>, String> {
    TopicsParams::new([Topic::Scope]).map_err(|error| format!("{error:?}"))
}

fn failed(error: &ClientError) -> String {
    error.to_string()
}

/// Sends `change` on `handle`'s connection, in order.
///
/// # Errors
///
/// The first call that fails, as text for the log.
pub(super) async fn apply(handle: Handle, change: Change) -> Result<(), String> {
    match change {
        Change::Start(routes) => {
            let params = select_params(routes)?;
            handle
                .call::<SystemSubscribe<TopicsParams<Topic>, SubscriptionSet>>(topics()?)
                .await
                .map_err(|error| failed(&error))?;
            handle
                .call::<meter::Select>(params)
                .await
                .map_err(|error| failed(&error))?;
        }
        Change::Select(routes) => {
            handle
                .call::<meter::Select>(select_params(routes)?)
                .await
                .map_err(|error| failed(&error))?;
        }
        Change::Stop => {
            handle
                .call::<meter::Select>(select_params(Vec::new())?)
                .await
                .map_err(|error| failed(&error))?;
            handle
                .call::<SystemUnsubscribe<TopicsParams<Topic>, SubscriptionSet>>(topics()?)
                .await
                .map_err(|error| failed(&error))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
