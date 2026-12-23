//! The helper side of the helper channel. Lifecycle, chrome, geometry and
//! browser requests travel on this channel.

use myxstream_ipc::client::{Peer, PeerEvent, PeerEvents};
use myxstream_ipc::codec::Request;
use myxstream_ipc::dto::inspector_channel::{
    BlockedCount, BlockedParams, ContentHeight, ContentHeightParams, Empty, GuiRequest,
    HelperNotification, LoadFailedParams, OpenUrlParams, ThemeOutcomeParams,
    content_root_not_allowed,
};
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::ExternalText;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};

use crate::state::{Action, HelperState};
use crate::ui::{LoopEvent, Notice, OpenFailure};
use myxstream_ipc::dto::plugin::inspector::PageUrl;

/// The `{}` every accepted request is answered with.
const EMPTY: Empty = Empty {};

/// How long the window thread may take to validate an open and build the
/// window (the default bound for a cross-actor wait).
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Where events for the window thread go.
pub trait UiSink {
    /// Posts `event`; `false` when the window thread has ended.
    fn post(&self, event: LoopEvent) -> bool;
}

impl UiSink for tao::event_loop::EventLoopProxy<LoopEvent> {
    fn post(&self, event: LoopEvent) -> bool {
        self.send_event(event).is_ok()
    }
}

/// How the helper ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// EOF on the channel (exit 0).
    Closed,
    /// GTK could not start, or the window thread ended on its own (exit 1).
    Failed,
}

/// The window thread's side of the loop.
#[derive(Debug)]
pub struct UiLink<S> {
    /// The window thread's event sink; `None` when it never started.
    pub sink: Option<S>,
    /// Its control notices.
    pub notices: mpsc::UnboundedReceiver<Notice>,
    /// Browser destinations.
    pub urls: mpsc::Receiver<PageUrl>,
    /// Its latest blocked count.
    pub blocked: watch::Receiver<u32>,
    /// Its latest companion height.
    pub height: watch::Receiver<Option<ContentHeight>>,
}

/// Runs the helper side of the channel until EOF or a failed start. The
/// link stays with the caller, which waits for the window thread to end.
pub async fn serve<S: UiSink>(peer: Peer, events: PeerEvents, ui: &mut UiLink<S>) -> Outcome {
    let ready = loop {
        match ui.notices.recv().await {
            Some(Notice::Ready) => break true,
            Some(Notice::InitFailed) | None => break false,
            // Nothing else is sent before readiness.
            Some(_) => {}
        }
    };
    let Some(sink) = ui.sink.as_ref().filter(|_| ready) else {
        tracing::error!("inspector window thread ended before it was ready");
        peer.shutdown().await;
        return Outcome::Failed;
    };
    if notify(&peer, &HelperNotification::Ready).await.is_err() {
        sink.post(LoopEvent::Quit);
        return Outcome::Closed;
    }
    let outcome = run(&peer, events, ui).await;
    if let Some(sink) = &ui.sink {
        sink.post(LoopEvent::Quit);
    }
    peer.shutdown().await;
    outcome
}

async fn run<S: UiSink>(peer: &Peer, mut events: PeerEvents, ui: &mut UiLink<S>) -> Outcome {
    let mut state = HelperState::new();
    let mut counting = true;
    let mut opening_urls = true;
    let mut sizing = true;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(PeerEvent::Request(request)) => {
                    answer(peer, &mut state, &request, ui).await;
                }
                Some(PeerEvent::Notification { method, .. }) => {
                    tracing::debug!(%method, "ignored GUI notification");
                }
                Some(PeerEvent::Closed(reason)) => {
                    tracing::debug!(%reason, "inspector channel closed");
                    return Outcome::Closed;
                }
                None => return Outcome::Closed,
            },
            notice = ui.notices.recv() => {
                let Some(notice) = notice else {
                    tracing::error!("inspector window thread ended");
                    return Outcome::Failed;
                };
                if counting && ui.blocked.has_changed().unwrap_or(false) {
                    forward_blocked(peer, &mut ui.blocked).await;
                }
                forward(peer, notice).await;
            }
            url = ui.urls.recv(), if opening_urls => {
                if let Some(url) = url {
                    let notification = HelperNotification::OpenUrl(OpenUrlParams { url });
                    let _sent = notify(peer, &notification).await;
                } else {
                    opening_urls = false;
                }
            }
            changed = ui.blocked.changed(), if counting => {
                if changed.is_err() {
                    // The window thread is ending; its notices say why.
                    counting = false;
                    continue;
                }
                forward_blocked(peer, &mut ui.blocked).await;
            }
            changed = ui.height.changed(), if sizing => {
                if changed.is_err() {
                    sizing = false;
                    continue;
                }
                let height = *ui.height.borrow_and_update();
                if let Some(height) = height {
                    let _sent = notify(peer, &HelperNotification::ContentHeight(ContentHeightParams { height })).await;
                }
            }
        }
    }
}

async fn forward_blocked(peer: &Peer, blocked: &mut watch::Receiver<u32>) {
    let count = *blocked.borrow_and_update();
    if let Some(count) = BlockedCount::new(i64::from(count)) {
        let _sent = notify(peer, &HelperNotification::Blocked(BlockedParams { count })).await;
    }
}

/// Answers one request.
async fn answer<S: UiSink>(
    peer: &Peer,
    state: &mut HelperState,
    request: &Request,
    ui: &mut UiLink<S>,
) {
    let Some(sink) = &ui.sink else { return };
    let outcome = match GuiRequest::decode(request) {
        Err(error) => Err(error),
        Ok(decoded) => match state.request(decoded) {
            Action::Ack => Ok(()),
            action @ (Action::Open(_) | Action::Replace(_)) => {
                let (params, replace) = match action {
                    Action::Open(params) => (params, false),
                    Action::Replace(params) => (params, true),
                    _ => return,
                };
                let (reply, receiver) = oneshot::channel();
                let opened = if sink.post(LoopEvent::Open {
                    params,
                    reply,
                    replace,
                }) {
                    match tokio::time::timeout(OPEN_TIMEOUT, receiver).await {
                        Ok(answered) => answered.unwrap_or(Err(OpenFailure::Window)),
                        Err(_elapsed) => {
                            tracing::error!("the window thread did not answer the open");
                            Err(OpenFailure::Window)
                        }
                    }
                } else {
                    Err(OpenFailure::Window)
                };
                state.opened(opened.is_ok());
                opened.map_err(|failure| match failure {
                    OpenFailure::Root(refusal) => {
                        tracing::debug!(?refusal, "content root refused");
                        content_root_not_allowed()
                    }
                    OpenFailure::Window => RpcError::internal(),
                })
            }
            Action::Drain => {
                let (reply, receiver) = oneshot::channel();
                let drained = sink.post(LoopEvent::Drain(reply))
                    && matches!(
                        tokio::time::timeout(OPEN_TIMEOUT, receiver).await,
                        Ok(Ok(true))
                    );
                // The UI has stopped accepting old page callbacks. Place
                // their already queued notices before the drain reply.
                if ui.blocked.has_changed().unwrap_or(false) {
                    forward_blocked(peer, &mut ui.blocked).await;
                }
                while let Ok(notice) = ui.notices.try_recv() {
                    forward(peer, notice).await;
                }
                while ui.urls.try_recv().is_ok() {}
                // No pending height for the old page may cross the drain reply.
                ui.height.mark_unchanged();
                drained.then_some(()).ok_or_else(RpcError::internal)
            }
            Action::Status(params) => {
                sink.post(LoopEvent::Status(params));
                Ok(())
            }
            Action::Chrome(params) => {
                sink.post(LoopEvent::Chrome(params));
                Ok(())
            }
            Action::Present => {
                sink.post(LoopEvent::Present);
                Ok(())
            }
            Action::Close => {
                sink.post(LoopEvent::Close);
                Ok(())
            }
            Action::Refuse(error) => Err(error),
        },
    };
    let _sent = peer
        .reply(request.id(), outcome.as_ref().map(|()| &EMPTY))
        .await;
}

/// Turns a window notice into its notification.
async fn forward(peer: &Peer, notice: Notice) {
    let notification = match notice {
        Notice::Loaded => HelperNotification::Loaded,
        Notice::LoadFailed(reason) => match ExternalText::new(reason) {
            Ok(reason) => HelperNotification::LoadFailed(LoadFailedParams { reason }),
            Err(_) => return,
        },
        Notice::CloseRequested => HelperNotification::CloseRequested,
        Notice::RetryRequested => HelperNotification::RetryRequested,
        Notice::ThemeOutcome(outcome) => {
            HelperNotification::ThemeOutcome(ThemeOutcomeParams { outcome })
        }
        Notice::Ready | Notice::InitFailed => return,
    };
    let _sent = notify(peer, &notification).await;
}

async fn notify(
    peer: &Peer,
    notification: &HelperNotification,
) -> Result<(), myxstream_ipc::client::ClientError> {
    peer.notify(notification.method(), notification).await
}

#[cfg(test)]
mod tests;
