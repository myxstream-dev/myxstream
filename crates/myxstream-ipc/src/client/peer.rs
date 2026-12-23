//! The symmetric endpoint of the inspector helper channel.
//!
//! The GUI and `myxstream-inspector` share one `socketpair`. Both ends are
//! the same [`Peer`]: each sends requests and notifications, answers the
//! requests it receives, and correlates replies only with requests it sent,
//! so the two request-id spaces are independent. The framing,
//! limits and admission are the daemon wire's, with the helper channel's
//! 2 MiB `maxFrameBytes` and `maxRequestBytes` both ways. There is no
//! `system` namespace and no topics. This is not the daemon server
//! (`ServerConfig::new` refuses [`Channel::InspectorHelper`]).
//!
//! Tasks: one reader actor owns the read half, the
//! frame splitter and the pending-call table; one writer task owns the
//! write half and drains a bounded frame queue in order. [`Peer`] owns
//! both: [`Peer::shutdown`] flushes and joins the writer (half-closing the
//! socket, which the other peer reads as EOF), and dropping the [`Peer`]
//! aborts both.
//!
//! **Back-pressure.** The reader hands requests and notifications to
//! [`PeerEvents`] through a bounded channel and stops reading while it is
//! full. A consumer that awaits [`Peer::call`] must therefore keep draining
//! [`PeerEvents`] in another branch or task, or the reply it waits for is
//! never read.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::error::{ClientError, Reason};
use super::method::{DEFAULT_CALL_TIMEOUT, Method};
use crate::codec::{
    EncodeError, FrameSplitter, Inbound, MethodName, Payload, PeerInbound, PeerRefusal, Request,
    RequestId, SplitEvent, admit_peer, encode_error, encode_notification, encode_reply,
    encode_request,
};
use crate::error::RpcError;
use crate::limits::Channel;

/// Bytes read from the socket per `read` call.
const READ_CHUNK: usize = 64 * 1_024;
/// Frames queued for the writer; senders wait while it is full.
const FRAME_CAPACITY: usize = 64;
/// Commands queued for the reader actor.
const COMMAND_CAPACITY: usize = 64;
/// The default capacity of [`PeerEvents`].
pub const DEFAULT_PEER_EVENT_CAPACITY: usize = 256;

/// A peer's method table: whether it answers `method`.
pub type MethodTable = fn(&MethodName) -> bool;

/// How a [`Peer`] runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeerOptions {
    channel: Channel,
    call_timeout: Duration,
    event_capacity: usize,
}

impl PeerOptions {
    /// The inspector helper channel: 2 MiB limits both ways, the
    /// 10 s default call timeout and
    /// [`DEFAULT_PEER_EVENT_CAPACITY`].
    #[must_use]
    pub const fn inspector_helper() -> Self {
        Self {
            channel: Channel::InspectorHelper,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            event_capacity: DEFAULT_PEER_EVENT_CAPACITY,
        }
    }

    /// Replaces the call timeout.
    #[must_use]
    pub const fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Replaces the event channel capacity (at least 1).
    #[must_use]
    pub const fn with_event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = if capacity == 0 { 1 } else { capacity };
        self
    }
}

impl Default for PeerOptions {
    fn default() -> Self {
        Self::inspector_helper()
    }
}

/// What the other peer sent, in arrival order.
#[derive(Debug)]
pub enum PeerEvent {
    /// A request the method table admitted. Decode its
    /// params with [`Request::params`] and answer it with [`Peer::reply`].
    Request(Request),
    /// A notification. Unknown methods are the consumer's to ignore.
    Notification {
        /// The notification method.
        method: MethodName,
        /// Its params object.
        params: Payload,
    },
    /// The channel closed; it is the last event. `WentAway` is EOF or a
    /// read error; `InvalidReply` is a protocol failure of the other peer
    /// (an oversized frame, a malformed reply or an `id: null` error).
    Closed(Reason),
}

/// The receiving half of a [`Peer`].
#[derive(Debug)]
pub struct PeerEvents {
    events: mpsc::Receiver<PeerEvent>,
}

impl PeerEvents {
    /// The next event, or `None` after [`PeerEvent::Closed`] has been
    /// taken and the reader has stopped.
    pub async fn recv(&mut self) -> Option<PeerEvent> {
        self.events.recv().await
    }
}

/// One end of the symmetric helper channel.
pub struct Peer {
    commands: mpsc::Sender<Command>,
    /// `None` only after [`Peer::shutdown`] has started.
    frames: Option<mpsc::Sender<Vec<u8>>>,
    next_id: AtomicU64,
    channel: Channel,
    call_timeout: Duration,
    reader: JoinHandle<()>,
    writer: Option<JoinHandle<()>>,
}

impl fmt::Debug for Peer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Peer")
            .field("channel", &self.channel)
            .field("call_timeout", &self.call_timeout)
            .finish_non_exhaustive()
    }
}

enum Command {
    Register {
        id: u64,
        reply: oneshot::Sender<Result<Payload, ClientError>>,
    },
    Forget {
        id: u64,
    },
    Close(Reason),
    #[cfg(test)]
    PendingCount(oneshot::Sender<usize>),
}

/// How long [`Peer::shutdown`] waits for queued frames to be written
/// (a cross-actor wait has a 5 s bound).
pub const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

impl Peer {
    /// Starts both tasks on `stream` on the current tokio runtime.
    /// `answers` is this peer's method table: a request for any other
    /// method is answered `-32601` by the reader itself.
    #[must_use]
    pub fn spawn(
        stream: UnixStream,
        options: PeerOptions,
        answers: MethodTable,
    ) -> (Self, PeerEvents) {
        let (read, write) = stream.into_split();
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let (frames, frame_rx) = mpsc::channel(FRAME_CAPACITY);
        let (event_tx, events) = mpsc::channel(options.event_capacity);
        let reader = Reader {
            read,
            commands: command_rx,
            events: event_tx,
            writer: frames.downgrade(),
            channel: options.channel,
            answers,
            pending: HashMap::new(),
        };
        let reader = tokio::spawn(reader.run());
        let writer = tokio::spawn(write_loop(write, frame_rx));
        let peer = Self {
            commands,
            frames: Some(frames),
            next_id: AtomicU64::new(1),
            channel: options.channel,
            call_timeout: options.call_timeout,
            reader,
            writer: Some(writer),
        };
        (peer, PeerEvents { events })
    }

    /// Sends request `M` and waits for its reply within the call timeout.
    ///
    /// # Errors
    ///
    /// The client errors: `Rpc` for the other peer's error object
    /// or a locally refused request (over `maxRequestBytes`, an invalid
    /// method name, params that cannot be encoded); `WentAway` when the
    /// channel closed; `Timeout` after the call timeout (a late reply is
    /// discarded); `InvalidReply` when the result does not decode, which
    /// also closes the channel.
    pub async fn call<M: Method>(&self, params: &M::Params) -> Result<M::Result, ClientError> {
        let number = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = RequestId::number(number).ok_or(ClientError::Rpc(RpcError::internal()))?;
        let method =
            MethodName::new(M::NAME).ok_or(ClientError::Rpc(RpcError::invalid_request()))?;
        let limit = self.channel.max_request_bytes();
        let frame = encode_request(&id, &method, M::wire_params(params), limit).map_err(|error| {
            if let EncodeError::TooLarge { .. } = error {
                ClientError::Rpc(RpcError::request_too_large(limit))
            } else {
                tracing::error!(method = M::NAME, %error, "helper-channel request does not encode");
                ClientError::Rpc(RpcError::internal())
            }
        })?;
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(Command::Register { id: number, reply })
            .await
            .map_err(|_| Reason::WentAway)?;
        if self.send_frame(frame).await.is_err() {
            // The channel is gone; the pending entry dies with the reader.
            return Err(Reason::WentAway.into());
        }
        match tokio::time::timeout(self.call_timeout, receiver).await {
            Err(_elapsed) => {
                // A full command queue only delays forgetting: the late
                // reply then finds no pending entry and is discarded.
                let _forgotten = self.commands.try_send(Command::Forget { id: number });
                Err(Reason::Timeout.into())
            }
            Ok(Err(_closed)) => Err(Reason::WentAway.into()),
            Ok(Ok(Err(error))) => Err(error),
            Ok(Ok(Ok(result))) => result.decode::<M::Result>().map_err(|error| {
                tracing::warn!(method = M::NAME, %error, "helper-channel reply does not decode");
                // Close and report InvalidReply.
                let _closing = self.commands.try_send(Command::Close(Reason::InvalidReply));
                Reason::InvalidReply.into()
            }),
        }
    }

    /// Sends a notification (allowed both ways on this channel).
    ///
    /// # Errors
    ///
    /// `Rpc` when the params cannot be encoded within `maxFrameBytes`
    /// (`-32603 limit_exceeded`, or `internal`); `WentAway` when the
    /// channel closed.
    pub async fn notify<P: Serialize + ?Sized>(
        &self,
        method: &str,
        params: &P,
    ) -> Result<(), ClientError> {
        let name = MethodName::new(method).ok_or(ClientError::Rpc(RpcError::invalid_request()))?;
        let limit = self.channel.max_frame_bytes();
        let frame = encode_notification(&name, params, limit).map_err(|error| {
            if let EncodeError::TooLarge { .. } = error {
                ClientError::Rpc(RpcError::reply_too_large(limit))
            } else {
                tracing::error!(method, %error, "helper-channel notification does not encode");
                ClientError::Rpc(RpcError::internal())
            }
        })?;
        self.send_frame(frame).await
    }

    /// Answers request `id` with `outcome`. A result over `maxFrameBytes`
    /// becomes `-32603 limit_exceeded` and one that cannot be encoded
    /// `-32603 internal`; both are logged.
    ///
    /// # Errors
    ///
    /// `WentAway` when the channel closed.
    pub async fn reply<R: Serialize + ?Sized>(
        &self,
        id: &RequestId,
        outcome: Result<&R, &RpcError>,
    ) -> Result<(), ClientError> {
        let encoded =
            encode_reply(id, outcome, self.channel.max_frame_bytes()).map_err(|error| {
                tracing::error!(%error, "helper-channel reply replacement does not encode");
                ClientError::Rpc(RpcError::internal())
            })?;
        if let Some(fault) = &encoded.fault {
            tracing::error!(?fault, "helper-channel reply replaced");
        }
        self.send_frame(encoded.frame).await
    }

    async fn send_frame(&self, frame: Vec<u8>) -> Result<(), ClientError> {
        let frames = self.frames.as_ref().ok_or(Reason::WentAway)?;
        frames
            .send(frame)
            .await
            .map_err(|_| Reason::WentAway.into())
    }

    /// Flushes every queued frame, half-closes the socket (the other peer
    /// reads EOF) and joins the writer within [`SHUTDOWN_FLUSH_TIMEOUT`]; then
    /// stops the reader. A peer that stops reading cannot hold this up: the
    /// writer is aborted at the bound.
    pub async fn shutdown(mut self) {
        // Dropping the last strong sender ends the writer's queue; the
        // reader only holds a weak one.
        self.frames = None;
        if let Some(mut writer) = self.writer.take() {
            // A join error is a cancelled or panicked writer: the frames are
            // lost either way and there is nothing left to do.
            if tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, &mut writer)
                .await
                .is_err()
            {
                tracing::warn!("helper channel flush timed out");
                writer.abort();
            }
        }
        // Dropping `self` stops the reader.
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(writer) = &self.writer {
            writer.abort();
        }
    }
}

/// Writes queued frames in order, then half-closes the socket.
async fn write_loop(write: OwnedWriteHalf, mut frames: mpsc::Receiver<Vec<u8>>) {
    while let Some(frame) = frames.recv().await {
        if let Err(error) = write_all(&write, &frame).await {
            tracing::debug!(%error, "helper channel write failed");
            return;
        }
    }
    // Dropping `write` shuts down the write half (EOF for the other peer).
}

async fn write_all(write: &OwnedWriteHalf, mut frame: &[u8]) -> io::Result<()> {
    while !frame.is_empty() {
        write.writable().await?;
        match write.try_write(frame) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => frame = frame.get(written..).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The reader actor: owns the read half, the splitter and the pending calls.
struct Reader {
    read: OwnedReadHalf,
    commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<PeerEvent>,
    writer: mpsc::WeakSender<Vec<u8>>,
    channel: Channel,
    answers: MethodTable,
    pending: HashMap<u64, oneshot::Sender<Result<Payload, ClientError>>>,
}

impl Reader {
    async fn run(mut self) {
        let mut splitter = FrameSplitter::requests(self.channel);
        let mut buffer = vec![0_u8; READ_CHUNK];
        let mut commands_open = true;
        let reason = 'read: loop {
            tokio::select! {
                // Registrations first: a request's entry is queued before
                // its frame is written, so it is in place before any reply
                // can be read.
                biased;
                command = self.commands.recv(), if commands_open => match command {
                    Some(Command::Register { id, reply }) => {
                        // A caller that gave up (its future was dropped, or
                        // its Forget did not fit the queue) has closed its
                        // receiver: prune it so the table stays bounded.
                        self.pending.retain(|_, pending| !pending.is_closed());
                        self.pending.insert(id, reply);
                    }
                    #[cfg(test)]
                    Some(Command::PendingCount(reply)) => {
                        self.pending.retain(|_, pending| !pending.is_closed());
                        let _sent = reply.send(self.pending.len());
                    }
                    Some(Command::Forget { id }) => {
                        self.pending.remove(&id);
                    }
                    Some(Command::Close(reason)) => break 'read reason,
                    None => commands_open = false,
                },
                readable = self.read.readable() => {
                    if readable.is_err() {
                        break 'read Reason::WentAway;
                    }
                    let read = match self.read.try_read(&mut buffer) {
                        Ok(0) => break 'read Reason::WentAway,
                        Ok(read) => read,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                        Err(_) => break 'read Reason::WentAway,
                    };
                    let mut input = buffer.get(..read).unwrap_or_default();
                    while let Some(event) = splitter.feed(&mut input) {
                        let outcome = match event {
                            SplitEvent::Frame(frame) => self.frame(&frame).await,
                            SplitEvent::Oversize { limit } => {
                                // Answer `limit_exceeded` with
                                // `id: null`, flush, close.
                                self.answer(None, &RpcError::request_too_large(limit)).await;
                                Some(Reason::InvalidReply)
                            }
                        };
                        if let Some(reason) = outcome {
                            break 'read reason;
                        }
                    }
                }
            }
        };
        for (_, reply) in self.pending.drain() {
            // A caller that gave up has dropped its receiver.
            let _delivered = reply.send(Err(reason.into()));
        }
        // A consumer that is gone does not need the close event.
        let _delivered = self.events.send(PeerEvent::Closed(reason)).await;
    }

    /// Handles one frame; `Some` closes the channel with that reason.
    async fn frame(&mut self, frame: &[u8]) -> Option<Reason> {
        match admit_peer(frame, self.answers) {
            Ok(PeerInbound::Request(request)) => {
                self.deliver(PeerEvent::Request(request)).await;
                None
            }
            Ok(
                PeerInbound::Notification { method, params }
                | PeerInbound::Reply(Inbound::Notification { method, params }),
            ) => {
                self.deliver(PeerEvent::Notification { method, params })
                    .await;
                None
            }
            Ok(PeerInbound::Reply(Inbound::Success { id, result })) => {
                self.complete(&id, Ok(result));
                None
            }
            Ok(PeerInbound::Reply(Inbound::Failure {
                id: Some(id),
                error,
            })) => {
                self.complete(&id, Err(ClientError::Rpc(error)));
                None
            }
            Ok(PeerInbound::Reply(Inbound::Failure { id: None, error })) => {
                // An uncorrelated error fails every pending call
                // and closes the channel.
                tracing::warn!(
                    code = error.code().value(),
                    "helper channel received an id:null error"
                );
                for (_, reply) in self.pending.drain() {
                    // clone: every pending call receives the same error.
                    let _delivered = reply.send(Err(ClientError::Rpc(error.clone())));
                }
                Some(Reason::InvalidReply)
            }
            Err(PeerRefusal::Answer(rejection)) => {
                self.answer(rejection.id(), rejection.error()).await;
                None
            }
            Err(PeerRefusal::Reply(error)) => {
                tracing::warn!(%error, "helper channel received an invalid reply");
                Some(Reason::InvalidReply)
            }
        }
    }

    async fn deliver(&self, event: PeerEvent) {
        // With the consumer gone, nothing can act on the event.
        let _delivered = self.events.send(event).await;
    }

    fn complete(&mut self, id: &RequestId, outcome: Result<Payload, ClientError>) {
        let RequestId::Number(number) = id else {
            tracing::debug!("helper channel discarded a reply with a foreign id");
            return;
        };
        if let Some(reply) = self.pending.remove(number) {
            // A caller that gave up has dropped its receiver.
            let _delivered = reply.send(outcome);
        } else {
            tracing::debug!(id = number, "helper channel discarded a late reply");
        }
    }

    async fn answer(&self, id: Option<&RequestId>, error: &RpcError) {
        let Some(writer) = self.writer.upgrade() else {
            return;
        };
        match encode_error(id, error, self.channel.max_frame_bytes()) {
            Ok(frame) => {
                // A closed writer means the channel is going away anyway.
                let _sent = writer.send(frame).await;
            }
            Err(error) => tracing::error!(%error, "helper-channel error reply does not encode"),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
