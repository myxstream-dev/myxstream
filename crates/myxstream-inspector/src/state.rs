//! The helper's request state machine.
//!
//! Requests are taken only after `inspector.ready` (the channel loop does
//! not read them earlier, so a request sent before readiness simply waits;
//! after a failed start the helper exits without answering). From then on:
//! exactly one `inspector.open` creates a window. `replace` changes the page
//! and `drain` finishes its sends while that window is open. Status and chrome
//! also apply only while open. `close` is idempotent in every
//! state; `focus` presents the window while open and is otherwise a no-op.
//! The helper rejects an invalid content root without opening the session,
//! and refuses any further open attempt. The GUI retries with a fresh helper.
//! A close is terminal: any later open is refused because the session is closed.

use myxstream_ipc::dto::inspector_channel::{
    ChromeParams, FocusState, GuiRequest, OpenParams, StatusParams, already_open, not_open,
    session_closed,
};
use myxstream_ipc::error::RpcError;

/// Where the helper is in its one session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// Ready, no open received yet.
    Ready,
    /// An open is being validated and its window created.
    Opening,
    /// The open was accepted; the window exists.
    Open,
    /// The open was refused; no window exists.
    Refused,
    /// Closed by `inspector.close`.
    Closed,
}

/// What the channel loop does with one request.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Answer `{}`; nothing reaches the window.
    Ack,
    /// Validate the root and create the window, then answer with the
    /// outcome and report it through [`HelperState::opened`].
    Open(Box<OpenParams>),
    /// Replace the page while keeping the window.
    Replace(Box<OpenParams>),
    /// Finish the current page's queued WebSocket writes.
    Drain,
    /// Answer `{}` and redraw the status strip.
    Status(StatusParams),
    /// Answer `{}` and refresh native/page look tokens.
    Chrome(Box<ChromeParams>),
    /// Answer `{}` and present the window.
    Present,
    /// Answer `{}` and close the page and window.
    Close,
    /// Answer with this error.
    Refuse(RpcError),
}

/// The helper's state machine.
#[derive(Debug)]
pub struct HelperState {
    phase: Phase,
}

impl Default for HelperState {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperState {
    /// A helper that has sent `ready`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            phase: Phase::Ready,
        }
    }

    /// Admits one decoded request.
    pub fn request(&mut self, request: GuiRequest) -> Action {
        match (self.phase, request) {
            (Phase::Ready, GuiRequest::Open(params)) => {
                self.phase = Phase::Opening;
                Action::Open(params)
            }
            (Phase::Closed, GuiRequest::Open(_)) => Action::Refuse(session_closed()),
            (_, GuiRequest::Open(_)) => Action::Refuse(already_open()),
            (Phase::Open, GuiRequest::Drain) => Action::Drain,
            (Phase::Open, GuiRequest::Replace(params)) => Action::Replace(params),
            (Phase::Open, GuiRequest::Status(params)) => Action::Status(params),
            (Phase::Open, GuiRequest::Chrome(params)) => Action::Chrome(params),
            (
                _,
                GuiRequest::Status(_)
                | GuiRequest::Chrome(_)
                | GuiRequest::Drain
                | GuiRequest::Replace(_),
            ) => Action::Refuse(not_open()),
            (Phase::Open, GuiRequest::Focus(focus)) => match focus.state {
                FocusState::In => Action::Present,
                FocusState::Out => Action::Ack,
            },
            (_, GuiRequest::Focus(_)) => Action::Ack,
            (Phase::Open, GuiRequest::Close) => {
                self.phase = Phase::Closed;
                Action::Close
            }
            (_, GuiRequest::Close) => {
                self.phase = Phase::Closed;
                Action::Ack
            }
        }
    }

    /// Records the outcome of the pending open.
    pub fn opened(&mut self, accepted: bool) {
        if self.phase == Phase::Opening {
            self.phase = if accepted {
                Phase::Open
            } else {
                Phase::Refused
            };
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
