//! The GUI-owned lifecycle connection for a settings page.

use myxstream_core::secret::Secret;
use myxstream_ipc::client::{
    ClientError, ConnectOptions, Connection, Endpoint, Event, Events, PendingCall, Reason,
};
use myxstream_ipc::dto::deck::common::SlotRefInput;
use myxstream_ipc::dto::deck::{DeckNotification, DeckdNotification};
use myxstream_ipc::dto::inspector_channel::Empty;
use myxstream_ipc::dto::plugin::inspector::{
    self, CloseParams, CloseResult, InspectorDeployment, InspectorSession, OpenParams,
    OpenUrlParams, PageUrl, SessionId,
};
use myxstream_ipc::dto::plugin::notifications::{
    InspectorClosedParams, InspectorProgressParams, PluginNotification,
};
use myxstream_ipc::dto::system::Hello;
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::Id;
use myxstream_ipc::types::Int;

/// The largest `blockedRequests` the wire admits.
pub const MAX_BLOCKED: u32 = 1_000_000;

/// What the session's own connection delivers.
#[derive(Debug)]
pub enum InspectorEvent {
    /// Registration and accepted message count from the page socket.
    Progress(InspectorProgressParams),
    /// deckd closed the session (`context_retired` or `registration_failed`);
    /// it is not told back.
    Closed(InspectorClosedParams),
    /// An owned notification could not be decoded: close the
    /// session.
    Lost,
    /// The connection closed: the session is gone (`connection-lost`).
    Disconnected(Reason),
}

/// One inspector session on its dedicated deck connection.
#[derive(Debug)]
pub struct InspectorLink {
    session: InspectorSession,
    sender: InspectorSender,
    receiver: InspectorReceiver,
}

/// Sends browser destinations and closes the session. Dropping it closes
/// the connection, which closes the session at
/// deckd; the receiver then reports `Disconnected`.
#[derive(Debug)]
pub struct InspectorSender {
    connection: Connection,
    session_id: Secret<String>,
}

/// The receiving half: only this session's owned-connection events.
#[derive(Debug)]
pub struct InspectorReceiver {
    events: Events<DeckNotification>,
    session_id: Secret<String>,
}

/// Opens a dedicated connection to `endpoint` (`Links::deck_endpoint`),
/// says `system.hello`, and opens the session for `slot`.
///
/// # Errors
///
/// The connection, handshake or `plugin.inspector.open` error;
/// the connection is closed when this fails.
pub async fn open_inspector_connection(
    endpoint: &Endpoint,
    slot: SlotRefInput,
    context: Option<myxstream_ipc::types::Id>,
    deployment: InspectorDeployment,
) -> Result<InspectorLink, ClientError> {
    let (connection, events) = Connection::connect::<DeckNotification>(
        endpoint,
        ConnectOptions::standard().with_error_reply_logging(),
    )
    .await?;
    let _: Hello = connection.hello().await?;
    let opened = connection
        .call::<inspector::Open>(&OpenParams {
            slot,
            context,
            deployment,
        })
        .await?;
    let session = opened.session;
    // clone: each half filters or addresses by the session handle.
    let session_id = Secret::new(session.get().session_id.as_str().to_owned());
    Ok(InspectorLink {
        sender: InspectorSender {
            connection,
            // clone: as above, one per half.
            session_id: session_id.clone(),
        },
        receiver: InspectorReceiver { events, session_id },
        session,
    })
}

impl InspectorLink {
    /// The session to hand the helper (`inspector.open`, minus `sessionId`
    /// and `installationId`).
    #[must_use]
    pub const fn session(&self) -> &InspectorSession {
        &self.session
    }

    /// The session and the two halves.
    #[must_use]
    pub fn split(self) -> (InspectorSession, InspectorSender, InspectorReceiver) {
        (self.session, self.sender, self.receiver)
    }
}

impl InspectorSender {
    /// Requests an external navigation through the plugin desktop opener.
    ///
    /// # Errors
    /// The client error of the call.
    pub async fn open_url(&self, url: PageUrl) -> Result<PendingCall<Empty>, ClientError> {
        let params = OpenUrlParams {
            session_id: wire_session_id(&self.session_id)?,
            url,
        };
        self.connection.send::<inspector::OpenUrl>(&params).await
    }

    /// Closes the session (`plugin.inspector.close`) reporting the helper's
    /// blocked requests, then closes the connection.
    ///
    /// # Errors
    ///
    /// The client error of the call; the connection closes either way, which
    /// closes the session at deckd.
    pub async fn close(self, helper_blocked: u32) -> Result<CloseResult, ClientError> {
        let blocked = helper_blocked.min(MAX_BLOCKED);
        // Unreachable: `blocked` is clamped to the member's range above.
        let blocked_requests =
            Int::new(i64::from(blocked)).ok_or_else(|| ClientError::Rpc(RpcError::internal()))?;
        let params = CloseParams {
            session_id: wire_session_id(&self.session_id)?,
            blocked_requests,
        };
        self.connection.call::<inspector::Close>(&params).await
    }
}

impl InspectorReceiver {
    /// The next event of this session's connection; `None` after
    /// [`InspectorEvent::Disconnected`]. Cancel-safe.
    pub async fn recv(&mut self) -> Option<InspectorEvent> {
        loop {
            let event = self.events.recv().await?;
            let mine = |id: &SessionId| id.as_str() == self.session_id.expose();
            return Some(match event {
                Event::Notification { item, .. } => match item {
                    DeckdNotification::Plugin(PluginNotification::InspectorProgress(event))
                        if mine(&event.session_id) =>
                    {
                        InspectorEvent::Progress(event)
                    }
                    DeckdNotification::Plugin(PluginNotification::InspectorClosed(closed))
                        if mine(&closed.session_id) =>
                    {
                        InspectorEvent::Closed(closed)
                    }
                    // No topics are subscribed here; nothing else is ours.
                    DeckdNotification::Deck(_) | DeckdNotification::Plugin(_) => continue,
                },
                Event::OwnedSessionLost => InspectorEvent::Lost,
                Event::Closed(reason) => InspectorEvent::Disconnected(reason),
                Event::ResyncRequired(_) | Event::RealtimeDropped(_) => continue,
            });
        }
    }
}

fn wire_session_id(secret: &Secret<String>) -> Result<SessionId, ClientError> {
    // clone: the wire DTO owns a redacted copy while the link retains its secret.
    Id::new(secret.expose().clone())
        .map(SessionId::new)
        .map_err(|_| ClientError::Rpc(RpcError::internal()))
}
