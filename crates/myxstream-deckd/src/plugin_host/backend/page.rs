//! An owned settings-page WebSocket.

use std::sync::Arc;
use std::time::Duration;

use myxstream_core::values::Id;
use myxstream_ipc::dto::plugin::inspector::SessionId;
use myxstream_ipc::dto::plugin::notifications::{
    InspectorClosedParams, InspectorClosedReason, InspectorProgressParams, PluginNotification,
};
use myxstream_ipc::types::Count;
use myxstream_plugins::launch::{InspectorSocket, InspectorSocketEvent, NativeRegistration};
use myxstream_plugins::sdk_provider::inspectors::{CloseReason, InspectorReply};
use myxstream_plugins::sdk_provider::{SdkError, SdkProvider};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout};

use super::StoreBackend;
use crate::plugin_host::native::Ticket;

const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

impl StoreBackend {
    pub(super) fn start_page(
        &self,
        owner: u64,
        session: Id,
        ticket: Ticket,
        outgoing: mpsc::Receiver<String>,
        terminal: oneshot::Receiver<CloseReason>,
    ) {
        // clone: the worker is owned by the backend and shares its actor and event sink.
        let sdk = Arc::clone(&self.sdk);
        // clone: the worker publishes progress to the same owning deck connection.
        let events = Arc::clone(&self.events);
        self.spawn_background(async move {
            let notify = |notification| events.publish(Some(owner), notification);
            let mut page = Page {
                sdk: &sdk,
                owner,
                session,
                outgoing,
                terminal,
                notify,
            };
            if let Some(reason) = page.run(ticket).await {
                page.publish_closed(reason);
            }
        });
    }
}

struct Page<'a, N> {
    sdk: &'a SdkProvider,
    owner: u64,
    session: Id,
    outgoing: mpsc::Receiver<String>,
    terminal: oneshot::Receiver<CloseReason>,
    notify: N,
}

impl<N: Fn(PluginNotification)> Page<'_, N> {
    async fn run(&mut self, ticket: Ticket) -> Option<InspectorClosedReason> {
        let socket = tokio::select! {
            reason = &mut self.terminal => return reason.ok().map(closed),
            registered = timeout(REGISTER_TIMEOUT, ticket.connection) => {
                registered.ok().and_then(Result::ok).and_then(NativeRegistration::into_page)
            }
        };
        let Some(mut socket) = socket else {
            return self.finish(InspectorClosedReason::RegistrationFailed).await;
        };
        let InspectorSocketEvent::Text(registration) = socket.receive().await? else {
            return None;
        };
        let reply = tokio::select! {
            reason = &mut self.terminal => return reason.ok().map(closed),
            reply = self.sdk.inspector_send(self.owner, &self.session, registration) => reply,
        };
        let Some(reply) = reply.ok().filter(|reply| reply.registered) else {
            return self.finish(InspectorClosedReason::RegistrationFailed).await;
        };
        self.progress(reply.counters.accepted);
        self.exchange(&mut socket, reply.counters.accepted).await
    }

    async fn exchange(
        &mut self,
        socket: &mut InspectorSocket<TcpStream>,
        mut messages: u64,
    ) -> Option<InspectorClosedReason> {
        let mut reported = messages;
        let mut next = Instant::now() + PROGRESS_INTERVAL;
        let sdk = self.sdk;
        let owner = self.owner;
        // clone: the in-flight future can finish without borrowing the page worker.
        let session = self.session.clone();
        let session = &session;
        let send = |frame| async move {
            match frame {
                Some(text) => sdk.inspector_send(owner, session, text).await,
                None => sdk.inspector_dropped(owner, session).await,
            }
        };
        let mut pending = std::pin::pin!(None);
        loop {
            let waiting = pending.as_ref().get_ref().is_some();
            tokio::select! {
                reason = &mut self.terminal => return reason.ok().map(closed),
                reply = std::future::poll_fn(|cx| {
                    pending.as_mut().as_pin_mut().map_or(std::task::Poll::Pending, |reply| std::future::Future::poll(reply, cx))
                }), if waiting => {
                    pending.set(None);
                    let Ok(reply): Result<InspectorReply, SdkError> = reply else { break };
                    if !reply.registered { break; }
                    messages = reply.counters.accepted;
                }
                frame = self.outgoing.recv() => {
                    let Some(frame) = frame else { return (&mut self.terminal).await.ok().map(closed) };
                    let written = tokio::select! {
                        biased;
                        reason = &mut self.terminal => return reason.ok().map(closed),
                        result = socket.send(&frame) => result,
                    };
                    if written.is_err() { break; }
                }
                event = socket.receive(), if !waiting => match event {
                    Some(InspectorSocketEvent::Text(text)) => {
                        pending.set(Some(send(Some(text))));
                    }
                    Some(InspectorSocketEvent::Dropped) => {
                        pending.set(Some(send(None)));
                    }
                    Some(InspectorSocketEvent::Control(bytes, close)) => {
                        let written = tokio::select! {
                            biased;
                            reason = &mut self.terminal => return reason.ok().map(closed),
                            result = socket.control(&bytes) => result,
                        };
                        if written.is_err() || close {
                            break;
                        }
                    }
                    None => break,
                },
                () = sleep_until(next), if reported != messages => {
                    self.progress(messages);
                    reported = messages;
                    next = Instant::now() + PROGRESS_INTERVAL;
                }
            }
        }
        self.finish(InspectorClosedReason::PageDisconnected).await
    }

    async fn finish(&mut self, reason: InspectorClosedReason) -> Option<InspectorClosedReason> {
        let result = self.sdk.inspector_close(self.owner, &self.session, 0).await;
        match self.terminal.try_recv() {
            Ok(reason) => Some(closed(reason)),
            Err(oneshot::error::TryRecvError::Closed) if result.is_err() => None,
            Err(_) => Some(reason),
        }
    }

    fn progress(&self, messages: u64) {
        (self.notify)(PluginNotification::InspectorProgress(
            InspectorProgressParams {
                // clone: the notification carries the connection-owned handle.
                session_id: SessionId::new(self.session.clone()),
                registered: true,
                messages: Count::new(messages).unwrap_or(Count::MAX),
            },
        ));
    }

    fn publish_closed(&self, reason: InspectorClosedReason) {
        (self.notify)(PluginNotification::InspectorClosed(InspectorClosedParams {
            // clone: the notification carries the connection-owned handle.
            session_id: SessionId::new(self.session.clone()),
            reason,
        }));
    }
}

const fn closed(reason: CloseReason) -> InspectorClosedReason {
    match reason {
        CloseReason::ContextRetired => InspectorClosedReason::ContextRetired,
        CloseReason::RegistrationFailed => InspectorClosedReason::RegistrationFailed,
        CloseReason::BacklogOverflow => InspectorClosedReason::BacklogOverflow,
    }
}
