//! The control thread's loop, independent of the `pipewire` crate.
//!
//! [`drive`] alternates between waiting on a [`Graph`] for inputs (graph
//! events and commands) and feeding them to the [`ControlState`]; it carries
//! out the resulting effects. The binding implements `Graph` over a real
//! `MainLoop`; tests implement it with scripted inputs.

use std::fmt::Debug;
use std::time::{Duration, Instant};

use myxstream_mixer::backend::BackendEventSink;
use tokio::sync::oneshot;

use super::event::{Effect, GraphEvent};
use super::request::Request;
use super::state::ControlState;

/// The longest single wait when nothing is scheduled. Commands and graph
/// events wake the loop earlier; this only bounds timer drift.
const MAX_POLL: Duration = Duration::from_millis(250);

/// One input to the control state.
#[derive(Debug)]
pub(crate) enum Input {
    Event(GraphEvent),
    Request(Request),
}

/// The graph side of the control thread.
pub(crate) trait Graph {
    /// Wait at most `timeout` for inputs and append whatever arrived.
    fn poll(&mut self, timeout: Duration, inputs: &mut Vec<Input>);
    /// Carry out one graph effect (`SetProps`, `EnumParams`, `SubscribeProps`,
    /// `SetMetadata`, `Sync`). A failure is reported back as a later
    /// `GraphEvent::Error` input, never by panicking.
    fn apply(&mut self, effect: Effect);
}

/// How the loop ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Ended {
    /// An orderly shutdown.
    Shutdown,
    /// The core was lost or never became ready.
    Lost(String),
}

/// Run the control loop until shutdown or core loss.
///
/// `startup` is completed with `Ok` once the registry mirror is complete, or
/// with the failure if the loop ends first (the caller exits 6).
pub(crate) fn drive<G: Graph>(
    graph: &mut G,
    events: &dyn BackendEventSink,
    startup: oneshot::Sender<Result<(), String>>,
    mut now: impl FnMut() -> Instant,
) -> Ended {
    let mut state = ControlState::new(now());
    let mut startup = Some(startup);
    let mut inputs = Vec::new();
    loop {
        let mut exit = false;
        for effect in state.take_effects() {
            match effect {
                Effect::Connected => {
                    if let Some(startup) = startup.take() {
                        let _ignored = startup.send(Ok(()));
                    }
                }
                Effect::Publish(event) => events.deliver(event),
                Effect::Exit => exit = true,
                other => graph.apply(other),
            }
        }
        if exit || state.is_finished() {
            break;
        }
        let at = now();
        let timeout = state
            .next_deadline()
            .map_or(MAX_POLL, |deadline| deadline.saturating_duration_since(at))
            .min(MAX_POLL);
        graph.poll(timeout, &mut inputs);
        let at = now();
        for input in inputs.drain(..) {
            match input {
                Input::Event(event) => state.on_event(&event, at),
                Input::Request(request) => state.on_request(request, at),
            }
        }
        state.tick(at);
    }
    let ended = state
        .lost_reason()
        .map_or(Ended::Shutdown, |reason| Ended::Lost(reason.to_owned()));
    if let Some(startup) = startup.take() {
        let reason = match &ended {
            Ended::Lost(reason) => reason.to_owned(),
            Ended::Shutdown => String::from("stopped before the registry was ready"),
        };
        let _ignored = startup.send(Err(reason));
    }
    ended
}
