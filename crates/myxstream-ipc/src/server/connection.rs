//! The connection actor: one task per
//! connection, running a reader that executes requests one at a time and a
//! writer that drains the outbound path, joined in the same task.
//!
//! Cancellation: the reader awaits each handler to completion even after
//! the client has gone; every other await is a socket readiness
//! wait, a fair semaphore acquire or a `Notify`, all of which are safe to
//! drop. Orderly daemon shutdown closes the read gate, waits for the current
//! handler and drains its FIFO; the [`Cleanup`] guard releases
//! the connection's state on every exit path.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::Instrument;

use super::bounds::Bounds;
use super::hub::{ConnShared, ConnectionHandle, DaemonShared, Gate, TopicSet, topic_bit};
use super::methods::{Builtin, Methods, Route, Service};
use super::outbound::{CloseReason, Next};
use super::reader::{FrameReader, Step};
use super::transport::{send_buffer_size, set_send_buffer_size, shutdown};
use crate::codec::{
    ASCII_GROWTH, EncodeError, EncodedReply, NoParams, ReplyFault, Request, RequestId, admit,
    ascii_reply, encode_error, encode_reply,
};
use crate::dto::system::{Hello, TopicsParams};
use crate::error::{RpcError, ToRpc};

/// What every connection task shares.
pub(crate) struct Shared<S: Service> {
    pub(crate) methods: Methods<S>,
    pub(crate) service: Arc<S>,
    pub(crate) hello: Hello,
    pub(crate) daemon: Arc<DaemonShared>,
}

/// Releases a connection's state however its task ends: closes and
/// discards its queue (releasing budgets), deregisters it, drops its
/// connection-scoped slots and calls the close hook.
struct Cleanup<'a, S: Service> {
    conn: &'a ConnShared,
    shared: &'a Shared<S>,
}

impl<S: Service> Drop for Cleanup<'_, S> {
    fn drop(&mut self) {
        self.shared
            .daemon
            .close_now(self.conn, CloseReason::Shutdown);
        self.shared.daemon.deregister(self.conn.id);
        self.conn.clear_slots();
        self.shared.service.connection_closed(self.conn.id);
    }
}

/// Runs one admitted connection until it closes.
pub(crate) async fn run<S: Service>(
    stream: UnixStream,
    conn: Arc<ConnShared>,
    shared: Arc<Shared<S>>,
) {
    let _cleanup = Cleanup {
        conn: &conn,
        shared: &shared,
    };
    let original_send_buffer = send_buffer_size(&stream).unwrap_or(0);
    conn.set_send_buffer(original_send_buffer);
    let bounds = shared.daemon.bounds;
    let reader = Reader {
        stream: &stream,
        conn: &conn,
        shared: &shared,
        bounds,
        frames: FrameReader::new(bounds.max_request, bounds.read_chunk),
        original_send_buffer,
        realtime_mode: false,
    };
    tokio::join!(reader.run(), write_loop(&stream, &conn, &shared.daemon));
}

/// Resolves once the connection is closing. Each call re-checks the state
/// before waiting, so a wake consumed elsewhere is never lost.
async fn closing(conn: &ConnShared) {
    loop {
        if conn.is_read_stopped() {
            return;
        }
        conn.reader_wake.notified().await;
    }
}

/// A frame read off the socket.
enum FrameOutcome {
    /// A complete frame and, if it is above 16 KiB, its large-parse permit.
    Frame(Vec<u8>, Option<OwnedSemaphorePermit>),
    /// The request limit was reached without `\n`.
    Oversize(crate::limits::FrameLimit),
    /// The connection is closing.
    Stop,
}

/// A timed read.
enum ReadOutcome {
    /// Bytes were read into the frame reader.
    Bytes,
    Eof,
    Timeout,
    Failed,
    Closing,
}

struct Reader<'a, S: Service> {
    stream: &'a UnixStream,
    conn: &'a Arc<ConnShared>,
    shared: &'a Arc<Shared<S>>,
    bounds: Bounds,
    frames: FrameReader,
    original_send_buffer: usize,
    realtime_mode: bool,
}

impl<S: Service> Reader<'_, S> {
    fn daemon(&self) -> &DaemonShared {
        &self.shared.daemon
    }

    async fn run(mut self) {
        loop {
            if !self.wait_gate().await {
                break;
            }
            let Some(reservation) = self.first_byte().await else {
                break;
            };
            match self.read_frame().await {
                FrameOutcome::Frame(frame, parse_permit) => {
                    self.serve(frame, parse_permit, reservation).await;
                }
                FrameOutcome::Oversize(limit) => {
                    // Answer with id null, flush, close.
                    let error = RpcError::request_too_large(limit);
                    let reply = encode_error(None, &error, self.bounds.max_frame);
                    self.finish(
                        reply.map(|frame| errored(frame, error)),
                        None,
                        reservation,
                        "",
                    )
                    .await;
                    self.daemon()
                        .close_after_flush(self.conn, CloseReason::OversizeFrame);
                    break;
                }
                FrameOutcome::Stop => break,
            }
        }
        // A daemon drain remains only a read stop until the current handler
        // has returned and queued its ordered notifications and reply.
        if !self.conn.is_closing() {
            self.daemon()
                .close_after_flush(self.conn, CloseReason::Shutdown);
        }
    }

    /// The read gate: the previous reply is queued (requests
    /// run one at a time, so it is) and unwritten bytes ≤ `maxFrameBytes`.
    async fn wait_gate(&self) -> bool {
        loop {
            match self.conn.gate(self.bounds.max_frame.get()) {
                Gate::Open => return true,
                Gate::Closing => return false,
                Gate::Shut => self.conn.reader_wake.notified().await,
            }
        }
    }

    /// Waits for the first byte of the next frame and takes the 64 KiB
    /// reservation **before** reading it; an idle connection
    /// holds none.
    async fn first_byte(&mut self) -> Option<OwnedSemaphorePermit> {
        let first = self.bounds.first_byte_reservation;
        if self.frames.has_buffered() {
            return self.reserve(first).await;
        }
        let (stream, conn) = (self.stream, self.conn);
        loop {
            tokio::select! {
                ready = stream.readable() => {
                    if ready.is_err() {
                        self.daemon().close_now(conn, CloseReason::SocketError);
                        return None;
                    }
                }
                () = closing(conn) => return None,
            }
            let permit = self.reserve(first).await?;
            let capacity = self.bounds.read_chunk;
            match self
                .frames
                .read_with(capacity, |buffer| stream.try_read(buffer))
            {
                Ok(0) => {
                    self.daemon().close_after_flush(conn, CloseReason::Eof);
                    return None;
                }
                Ok(_) => return Some(permit),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    self.daemon().close_now(conn, CloseReason::SocketError);
                    return None;
                }
            }
        }
    }

    /// Reads until a frame is complete. Only time spent waiting for bytes
    /// counts toward the 10 s incomplete-frame limit; waiting for the
    /// large-parse permit does not.
    async fn read_frame(&mut self) -> FrameOutcome {
        let mut reading_left = self.bounds.incomplete_frame;
        let mut parse_permit = None;
        loop {
            match self.frames.step() {
                Step::Frame(frame) => return FrameOutcome::Frame(frame, parse_permit),
                Step::Oversize(limit) => return FrameOutcome::Oversize(limit),
                Step::NeedPermit => {
                    // clone: the acquire future owns a handle on the permit.
                    let permit = Arc::clone(&self.daemon().parse_permit);
                    tokio::select! {
                        acquired = permit.acquire_owned() => match acquired {
                            Ok(acquired) => {
                                parse_permit = Some(acquired);
                                self.frames.grant_permit();
                            }
                            Err(_) => return FrameOutcome::Stop,
                        },
                        () = closing(self.conn) => return FrameOutcome::Stop,
                    }
                }
                Step::Read(capacity) => match self.timed_read(capacity, &mut reading_left).await {
                    ReadOutcome::Bytes => {}
                    ReadOutcome::Eof => {
                        // The unterminated fragment is discarded.
                        self.daemon().close_after_flush(self.conn, CloseReason::Eof);
                        return FrameOutcome::Stop;
                    }
                    ReadOutcome::Timeout => {
                        self.daemon().close_now(self.conn, CloseReason::Stall);
                        return FrameOutcome::Stop;
                    }
                    ReadOutcome::Failed => {
                        self.daemon().close_now(self.conn, CloseReason::SocketError);
                        return FrameOutcome::Stop;
                    }
                    ReadOutcome::Closing => return FrameOutcome::Stop,
                },
            }
        }
    }

    async fn timed_read(&mut self, capacity: usize, left: &mut Duration) -> ReadOutcome {
        let (stream, conn) = (self.stream, self.conn);
        loop {
            let started = Instant::now();
            let ready = tokio::select! {
                ready = timeout(*left, stream.readable()) => ready,
                () = closing(conn) => return ReadOutcome::Closing,
            };
            *left = left.saturating_sub(started.elapsed());
            match ready {
                Err(_) => return ReadOutcome::Timeout,
                Ok(Err(_)) => return ReadOutcome::Failed,
                Ok(Ok(())) => {}
            }
            match self
                .frames
                .read_with(capacity, |buffer| stream.try_read(buffer))
            {
                Ok(0) => return ReadOutcome::Eof,
                Ok(_) => return ReadOutcome::Bytes,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if left.is_zero() {
                        return ReadOutcome::Timeout;
                    }
                }
                Err(_) => return ReadOutcome::Failed,
            }
        }
    }

    /// Takes `bytes` of the reply budget, waiting in FIFO order.
    async fn reserve(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        let count = self.permit_count(bytes);
        // clone: the acquire future owns a handle on the budget.
        let budget = Arc::clone(&self.daemon().reply_budget);
        tokio::select! {
            permit = budget.acquire_many_owned(count) => permit.ok(),
            () = closing(self.conn) => None,
        }
    }

    /// Resizes `permit` to `bytes`: shrinking returns the excess at once,
    /// growing waits in FIFO order. `false` if the connection closed first.
    async fn resize(&self, permit: &mut OwnedSemaphorePermit, bytes: usize) -> bool {
        let target = usize::try_from(self.permit_count(bytes)).unwrap_or(usize::MAX);
        let held = permit.num_permits();
        if held > target {
            drop(permit.split(held.saturating_sub(target)));
            return true;
        }
        if held == target {
            return true;
        }
        match self.reserve(target.saturating_sub(held)).await {
            Some(extra) => {
                permit.merge(extra);
                true
            }
            None => false,
        }
    }

    /// A byte count as semaphore permits, never more than the whole budget
    /// (a larger acquire would wait forever).
    fn permit_count(&self, bytes: usize) -> u32 {
        let bytes = bytes.min(self.bounds.reply_budget);
        u32::try_from(bytes).unwrap_or(u32::MAX)
    }

    /// Admits, decodes and executes one request frame, then queues its
    /// reply.
    async fn serve(
        &mut self,
        frame: Vec<u8>,
        parse_permit: Option<OwnedSemaphorePermit>,
        mut reservation: OwnedSemaphorePermit,
    ) {
        let max_frame = self.bounds.max_frame;
        let admitted = admit(&frame, |method| self.shared.methods.is_known(method));
        drop(frame);
        let request = match admitted {
            Ok(request) => request,
            Err(rejection) => {
                drop(parse_permit);
                let error = rejection.error().clone(); // clone: the queued reply retains its log metadata after admission drops.
                let reply = encode_error(rejection.id(), &error, max_frame);
                self.finish(
                    reply.map(|frame| errored(frame, error)),
                    rejection.id(),
                    reservation,
                    "",
                )
                .await;
                return;
            }
        };
        // clone: the id outlives the request's parse tree.
        let id = request.id().clone();
        let method = request.method().as_str().to_owned();
        let span = tracing::debug_span!("rpc", method = %method, id = %id);
        let Some(route) = self.shared.methods.route(request.method()) else {
            // Admission consulted the same table; unreachable in practice.
            drop(parse_permit);
            tracing::error!(parent: &span, "an admitted method has no route");
            let error = RpcError::internal();
            let reply = encode_error(Some(&id), &error, max_frame);
            self.finish(
                reply.map(|frame| errored(frame, error)),
                Some(&id),
                reservation,
                &method,
            )
            .await;
            return;
        };
        match route {
            Route::Builtin(builtin) => {
                let reply = self.builtin(builtin, &request, &id);
                // The parse tree is dropped before the top-up.
                drop(request);
                drop(parse_permit);
                span.in_scope(|| tracing::debug!("built-in answered"));
                self.finish(reply, Some(&id), reservation, &method).await;
            }
            Route::Handler(handler) => {
                let prepared = (handler.prepare)(&request);
                // A bound counts the reply as encoded; its ASCII form may be
                // longer.
                let growth = if self.conn.is_ascii() {
                    ASCII_GROWTH
                } else {
                    1
                };
                let bound = handler
                    .reply_bound
                    .unwrap_or(max_frame.get())
                    .saturating_mul(growth)
                    .min(max_frame.get());
                drop(request);
                drop(parse_permit);
                let call = match prepared {
                    Ok(call) => call,
                    Err(error) => {
                        let error = error.to_rpc();
                        let reply = encode_error(Some(&id), &error, max_frame);
                        self.finish(
                            reply.map(|frame| errored(frame, error)),
                            Some(&id),
                            reservation,
                            &method,
                        )
                        .await;
                        return;
                    }
                };
                if !self.resize(&mut reservation, bound).await {
                    return;
                }
                let handle = ConnectionHandle::new(
                    // clone: the handler owns its connection handle.
                    Arc::clone(self.conn),
                    // clone: as above, for the daemon state.
                    Arc::clone(&self.shared.daemon),
                );
                // clone: the handler owns its handle on the daemon state.
                let service = Arc::clone(&self.shared.service);
                // clone: the id also names a reply replaced in `finish`.
                let reply = call(service, handle, id.clone(), max_frame)
                    .instrument(span)
                    .await;
                self.finish(reply, Some(&id), reservation, &method).await;
            }
        }
    }

    /// Answers a `system.*` built-in on the connection actor.
    fn builtin(
        &mut self,
        builtin: Builtin,
        request: &Request,
        id: &RequestId,
    ) -> Result<EncodedReply, EncodeError> {
        let max_frame = self.bounds.max_frame;
        match builtin {
            Builtin::Hello => match request.params::<NoParams>() {
                Ok(NoParams {}) => encode_reply(id, Ok(&self.shared.hello), max_frame),
                Err(error) => {
                    let error = error.to_rpc();
                    encode_error(Some(id), &error, max_frame).map(|frame| errored(frame, error))
                }
            },
            Builtin::AsciiFrames => match request.params::<NoParams>() {
                Ok(NoParams {}) => {
                    // Before the reply is queued, which is thus ASCII too.
                    self.daemon().write_ascii(self.conn);
                    encode_reply(id, Ok(&NoParams {}), max_frame)
                }
                Err(error) => {
                    let error = error.to_rpc();
                    encode_error(Some(id), &error, max_frame).map(|frame| errored(frame, error))
                }
            },
            Builtin::Subscribe | Builtin::Unsubscribe => {
                let params = match request.params::<TopicsParams<S::Topic>>() {
                    Ok(params) => params,
                    Err(error) => {
                        let error = error.to_rpc();
                        return encode_error(Some(id), &error, max_frame)
                            .map(|frame| errored(frame, error));
                    }
                };
                let listed = params
                    .topics()
                    .fold(0_u64, |bits, topic| bits | topic_bit(topic));
                let current = self.conn.topic_bits();
                let bits = if builtin == Builtin::Subscribe {
                    current | listed
                } else {
                    current & !listed
                };
                // Applies to every notification enqueued from now on,
                // before the reply is queued.
                self.conn.set_topic_bits(bits);
                if builtin == Builtin::Subscribe {
                    // A new realtime subscriber's first frame is full.
                    self.conn.mark_dropped(listed & self.daemon().realtime_bits);
                }
                self.apply_send_buffer(bits);
                let set = TopicSet::<S::Topic>::from_bits(bits);
                self.shared.service.subscriptions_changed(self.conn.id, set);
                match set.to_reply() {
                    Ok(reply) => encode_reply(id, Ok(&reply), max_frame),
                    Err(error) => {
                        tracing::error!(%error, "subscription set could not be built");
                        let error = RpcError::internal();
                        encode_error(Some(id), &error, max_frame).map(|frame| errored(frame, error))
                    }
                }
            }
        }
    }

    /// `SO_SNDBUF` is 16 KiB while any realtime topic is subscribed and is
    /// restored when the last one goes.
    fn apply_send_buffer(&mut self, bits: u64) {
        let realtime = bits & self.daemon().realtime_bits != 0;
        if realtime == self.realtime_mode {
            return;
        }
        // Linux stores twice the requested size and reports what it
        // stores, so the original is restored by requesting half of it.
        let request = if realtime {
            self.bounds.realtime_send_buffer
        } else {
            self.original_send_buffer / 2
        };
        if let Err(error) = set_send_buffer_size(self.stream, request) {
            tracing::warn!(connection = %self.conn.id, %error, "could not change the socket send buffer");
        }
        self.realtime_mode = realtime;
        self.conn
            .set_send_buffer(send_buffer_size(self.stream).unwrap_or(0));
    }

    /// Queues a reply, shrinking (or, after a bound violation, growing) the
    /// reservation to its size as written. This is where a reply takes its
    /// ASCII form, on a connection that asked for it; `id` is its request's.
    async fn finish(
        &self,
        reply: Result<EncodedReply, EncodeError>,
        id: Option<&RequestId>,
        mut reservation: OwnedSemaphorePermit,
        method: &str,
    ) {
        let reply = if self.conn.is_ascii() {
            reply.and_then(|reply| ascii_reply(reply, id, self.bounds.max_frame))
        } else {
            reply
        };
        let EncodedReply {
            frame,
            fault,
            error,
        } = match reply {
            Ok(reply) => reply,
            Err(error) => {
                // Only a replacement error frame that cannot be encoded gets
                // here, which a valid limit excludes.
                tracing::error!(method, %error, "reply could not be encoded; closing the connection");
                self.daemon().close_now(self.conn, CloseReason::SocketError);
                return;
            }
        };
        if let Some(error) = error.as_ref() {
            log_refused_reply(method, error);
        }
        match fault {
            Some(ReplyFault::Oversize { length }) => {
                super::counters::bump(&self.daemon().counters.oversize_replies);
                tracing::error!(
                    method,
                    length,
                    "reply exceeded the frame limit; replaced by -32603"
                );
            }
            Some(ReplyFault::Encode(error)) => {
                tracing::error!(method, %error, "reply could not be encoded; replaced by -32603");
            }
            None => {}
        }
        if reservation.num_permits() < frame.len() {
            tracing::error!(
                method,
                length = frame.len(),
                "reply larger than its declared bound"
            );
        }
        if !self.resize(&mut reservation, frame.len()).await {
            return;
        }
        self.daemon()
            .push_reply(self.conn, Arc::from(frame), Some(reservation));
    }
}

fn errored(frame: Vec<u8>, error: RpcError) -> EncodedReply {
    EncodedReply {
        frame,
        fault: None,
        error: Some(error),
    }
}

fn log_refused_reply(method: &str, error: &RpcError) {
    tracing::info!(
        method,
        error_code = error.code().value(),
        error_kind = error.kind().as_str(),
        error_id = error.fixed_identifier().unwrap_or(""),
        data_path = error.data().text("path").unwrap_or(""),
        data_state = error.data().text("state").unwrap_or(""),
        data_rule = error.data().text("rule").unwrap_or(""),
        "JSON-RPC request refused"
    );
}

/// The writer: FIFO frames in order, realtime slots only on an empty FIFO,
/// and the stall window.
async fn write_loop(stream: &UnixStream, conn: &ConnShared, daemon: &DaemonShared) {
    let mut last_progress = Instant::now();
    let mut busy = false;
    loop {
        match conn.take_next() {
            Next::Closed | Next::Flushed => {
                shutdown(stream);
                return;
            }
            Next::Idle => {
                busy = false;
                conn.writer_wake.notified().await;
            }
            Next::Fifo(mut frame) => {
                if !busy {
                    last_progress = Instant::now();
                    busy = true;
                }
                // clone: the bytes are read while the reservation is released.
                let bytes = Arc::clone(&frame.bytes);
                let notification = frame.notification;
                let mut on_written = |written: usize| {
                    daemon.wrote_fifo(conn, written, notification);
                    if let Some(reservation) = frame.reservation.as_mut() {
                        drop(reservation.split(written.min(reservation.num_permits())));
                    }
                };
                if !write_all(
                    stream,
                    conn,
                    daemon,
                    &bytes,
                    &mut last_progress,
                    &mut on_written,
                )
                .await
                {
                    return;
                }
                conn.reader_wake.notify_one();
            }
            Next::Realtime(bytes) => {
                if !busy {
                    last_progress = Instant::now();
                    busy = true;
                }
                let written = write_all(
                    stream,
                    conn,
                    daemon,
                    &bytes,
                    &mut last_progress,
                    &mut |_| {},
                )
                .await;
                conn.wrote_realtime(bytes.len());
                if !written {
                    return;
                }
            }
        }
    }
}

/// Writes `bytes` completely, or closes the connection: after 10 s with
/// unwritten bytes and no byte accepted (stall), on a socket error, or when
/// another party closed it immediately.
async fn write_all(
    stream: &UnixStream,
    conn: &ConnShared,
    daemon: &DaemonShared,
    bytes: &[u8],
    last_progress: &mut Instant,
    on_written: &mut (dyn FnMut(usize) + Send),
) -> bool {
    let mut offset = 0;
    while offset < bytes.len() {
        let rest = bytes.get(offset..).unwrap_or_default();
        match stream.try_write(rest) {
            Ok(0) => {
                daemon.close_now(conn, CloseReason::SocketError);
                shutdown(stream);
                return false;
            }
            Ok(written) => {
                offset = offset.saturating_add(written);
                *last_progress = Instant::now();
                on_written(written);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let deadline = *last_progress + daemon.bounds.stall;
                tokio::select! {
                    ready = timeout_at(deadline, stream.writable()) => match ready {
                        Err(_) => {
                            daemon.close_now(conn, CloseReason::Stall);
                            shutdown(stream);
                            return false;
                        }
                        Ok(Err(_)) => {
                            daemon.close_now(conn, CloseReason::SocketError);
                            shutdown(stream);
                            return false;
                        }
                        Ok(Ok(())) => {}
                    },
                    () = conn.writer_wake.notified() => {
                        if conn.is_closed_immediately() {
                            shutdown(stream);
                            return false;
                        }
                    }
                }
            }
            Err(_) => {
                daemon.close_now(conn, CloseReason::SocketError);
                shutdown(stream);
                return false;
            }
        }
    }
    true
}
