//! Connection records, the daemon-wide registry and budgets, and the
//! handles producers use to reach connections.
//!
//! **Locks.** The server holds three `std::sync::Mutex` locks, and nothing
//! else:
//!
//! - each connection's `Mutex<Outbound>`, shared through an `Arc` with that
//!   connection's writer and with every producer (engine, other
//!   connections' handlers, realtime ticks). A channel does not fit: a push
//!   never awaits, byte budgets are admitted atomically with the push, and
//!   an unsent realtime frame is replaced in place;
//! - each connection's `Mutex<StateSlots>` (connection-scoped state, read
//!   by producers and dropped atomically on close);
//! - the registry mutex (connection id → record), so `Hub::publish` fans out
//!   without an actor round-trip.
//!
//! Invariants: no guard is held across `.await` (clippy
//! `await_holding_lock` is denied); each hold is O(1), or at most 512 slot
//! keys, except that a registry hold may convert one notification to its ASCII
//! form, once for each subscriber that asked for it; the registry is always locked before a connection, never after; a
//! poisoned connection lock closes that connection.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde::Serialize;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use super::bounds::Bounds;
use super::counters::{Counters, bump};
use super::outbound::{
    CloseMode, CloseReason, Next, Outbound, Realtime, Refused, SlotCaps, SlotId,
};
use crate::codec::{MethodName, ascii_frame, encode_notification};
use crate::dto::system::{IpcCounters, SubscriptionSet, Topic, TopicClass};
use crate::limits::FrameLimit;
use crate::types::{TopicName, ValueError};

/// A per-daemon connection id, from 1; never on the wire.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ConnectionId(u64);

impl ConnectionId {
    /// The numeric id.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ConnectionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// A connection's topic set, as handed to the subscription hook.
pub struct TopicSet<T> {
    bits: u64,
    topic: PhantomData<fn() -> T>,
}

impl<T> Clone for TopicSet<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for TopicSet<T> {}

impl<T> PartialEq for TopicSet<T> {
    fn eq(&self, other: &Self) -> bool {
        self.bits == other.bits
    }
}

impl<T> Eq for TopicSet<T> {}

impl<T: Topic> fmt::Debug for TopicSet<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_set().entries(self.iter()).finish()
    }
}

impl<T: Topic> TopicSet<T> {
    pub(crate) const fn from_bits(bits: u64) -> Self {
        Self {
            bits,
            topic: PhantomData,
        }
    }

    /// Whether `topic` is in the set.
    #[must_use]
    pub fn contains(self, topic: T) -> bool {
        self.bits & topic_bit(topic) != 0
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.bits == 0
    }

    /// The topics, in allow-list order.
    pub fn iter(self) -> impl Iterator<Item = T> {
        T::ALL
            .iter()
            .copied()
            .filter(move |topic| self.contains(*topic))
    }

    /// The set as the `system.subscribe` reply: names sorted by code point.
    /// `Server::new` validated every name and the allow-list length, so an
    /// error here is a bug.
    pub(crate) fn to_reply(self) -> Result<SubscriptionSet, ValueError> {
        let names = self
            .iter()
            .map(|topic| TopicName::new(topic.name()))
            .collect::<Result<Vec<_>, _>>()?;
        SubscriptionSet::new(names)
    }
}

/// The index of `topic` in its allow-list.
pub(crate) fn topic_index<T: Topic>(topic: T) -> Option<u32> {
    T::ALL
        .iter()
        .position(|listed| *listed == topic)
        .and_then(|index| u32::try_from(index).ok())
}

/// The bit of `topic` in a [`TopicSet`]; 0 for a topic outside the first 64.
pub(crate) fn topic_bit<T: Topic>(topic: T) -> u64 {
    topic_index(topic)
        .and_then(|index| 1_u64.checked_shl(index))
        .unwrap_or(0)
}

/// The read gate's state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Gate {
    /// The next request may be read.
    Open,
    /// Too many unwritten bytes; wait for the writer.
    Shut,
    /// The connection is closing; stop reading.
    Closing,
}

/// Type-keyed connection-scoped state; `None` once
/// the connection has closed.
type StateSlots = Option<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>;

/// One connection's shared record.
pub(crate) struct ConnShared {
    pub(crate) id: ConnectionId,
    topics: AtomicU64,
    /// Per realtime topic, the drop flag, one bit per
    /// topic index: set by the connection side, test-and-cleared by the
    /// producer. Lock-free.
    dropped: AtomicU64,
    /// Stops admission without closing the outbound FIFO. The reader turns
    /// this into an after-flush close after its current handler returns.
    draining: AtomicBool,
    /// Whether every frame is written in its ASCII form. Set once, by
    /// [`DaemonShared::write_ascii`], under the registry and outbound locks,
    /// so a producer that holds either one sees a settled value.
    ascii: AtomicBool,
    outbound: Mutex<Outbound>,
    /// Mirror of the outbound notification bytes, read lock-free when the
    /// daemon-wide cap looks for the largest backlog.
    backlog: AtomicUsize,
    /// The send buffer the kernel reported after the last change.
    send_buffer: AtomicUsize,
    slots: Mutex<StateSlots>,
    /// The daemon state, for the close accounting of a poisoned lock. Weak:
    /// the registry already holds this record strongly.
    daemon: Weak<DaemonShared>,
    pub(crate) writer_wake: Notify,
    pub(crate) reader_wake: Notify,
}

impl fmt::Debug for ConnShared {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnShared")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Locks the registry. It holds only ids and handles, so a poisoned
/// registry is still consistent; the poison is logged and cleared.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        tracing::error!("a server lock was poisoned");
        mutex.clear_poison();
        poisoned.into_inner()
    })
}

impl ConnShared {
    fn new(id: ConnectionId, daemon: Weak<DaemonShared>) -> Self {
        Self {
            id,
            topics: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            draining: AtomicBool::new(false),
            ascii: AtomicBool::new(false),
            outbound: Mutex::new(Outbound::default()),
            backlog: AtomicUsize::new(0),
            send_buffer: AtomicUsize::new(0),
            slots: Mutex::new(Some(HashMap::new())),
            daemon,
            writer_wake: Notify::new(),
            reader_wake: Notify::new(),
        }
    }

    /// Locks the outbound state. A poisoned lock (a panic while it was
    /// held, possible only where panics unwind) closes the connection, since
    /// its queue may be half-edited. The close is the normal one:
    /// the released notification bytes go back to the daemon-wide budget,
    /// the backlog mirror is zeroed, both sides are woken and the close is
    /// recorded.
    fn outbound(&self) -> MutexGuard<'_, Outbound> {
        self.outbound.lock().unwrap_or_else(|poisoned| {
            self.outbound.clear_poison();
            let mut outbound = poisoned.into_inner();
            let newly = outbound.close().is_none();
            if let Some(released) = outbound.close_immediately(CloseReason::Poisoned) {
                self.backlog.store(0, Ordering::SeqCst);
                if let Some(daemon) = self.daemon.upgrade() {
                    release(&daemon.notification_bytes, released);
                    if newly {
                        daemon.count_close(self.id, CloseReason::Poisoned);
                    }
                }
                self.wake_all();
            }
            outbound
        })
    }

    /// Locks the state slots; a poisoned lock drops them as on close.
    fn slots(&self) -> MutexGuard<'_, StateSlots> {
        self.slots.lock().unwrap_or_else(|poisoned| {
            tracing::error!(connection = %self.id, "slot lock poisoned; dropping the slots");
            self.slots.clear_poison();
            let mut slots = poisoned.into_inner();
            slots.take();
            slots
        })
    }

    pub(crate) fn topic_bits(&self) -> u64 {
        self.topics.load(Ordering::SeqCst)
    }

    pub(crate) fn set_topic_bits(&self, bits: u64) {
        self.topics.store(bits, Ordering::SeqCst);
    }

    pub(crate) fn set_send_buffer(&self, bytes: usize) {
        self.send_buffer.store(bytes, Ordering::Relaxed);
    }

    /// Sets the drop flags of `bits`: a new realtime subscriber gets a full
    /// first frame.
    pub(crate) fn mark_dropped(&self, bits: u64) {
        self.dropped.fetch_or(bits, Ordering::SeqCst);
    }

    fn set_dropped(&self, bit: u64) {
        self.dropped.fetch_or(bit, Ordering::SeqCst);
    }

    pub(crate) fn take_dropped(&self, bit: u64) -> bool {
        self.dropped.fetch_and(!bit, Ordering::SeqCst) & bit != 0
    }

    /// Whether frames are written in their ASCII form.
    pub(crate) fn is_ascii(&self) -> bool {
        self.ascii.load(Ordering::SeqCst)
    }

    pub(crate) fn gate(&self, max_unwritten: usize) -> Gate {
        if self.draining.load(Ordering::SeqCst) {
            return Gate::Closing;
        }
        let outbound = self.outbound();
        if outbound.close().is_some() {
            Gate::Closing
        } else if outbound.fifo_bytes() <= max_unwritten {
            Gate::Open
        } else {
            Gate::Shut
        }
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.outbound().close().is_some()
    }

    pub(crate) fn is_read_stopped(&self) -> bool {
        self.draining.load(Ordering::SeqCst) || self.is_closing()
    }

    pub(crate) fn request_drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
        self.reader_wake.notify_one();
    }

    pub(crate) fn is_closed_immediately(&self) -> bool {
        matches!(self.outbound().close(), Some((CloseMode::Immediate, _)))
    }

    pub(crate) fn take_next(&self) -> Next {
        self.outbound().take_next()
    }

    /// A realtime frame of `length` bytes was written completely.
    pub(crate) fn wrote_realtime(&self, length: usize) {
        self.outbound().wrote_realtime(length);
    }

    fn wake_all(&self) {
        self.writer_wake.notify_one();
        self.reader_wake.notify_one();
    }

    /// Drops every connection-scoped state slot.
    pub(crate) fn clear_slots(&self) {
        // Bind first so the values drop after the guard: a slot's `Drop`
        // may use this connection's handle.
        let slots = self.slots().take();
        drop(slots);
    }
}

/// The daemon-wide state every connection shares.
pub(crate) struct DaemonShared {
    pub(crate) bounds: Bounds,
    pub(crate) counters: Counters,
    registry: Mutex<BTreeMap<ConnectionId, Arc<ConnShared>>>,
    /// Unwritten notification bytes across connections (64 MiB bound).
    notification_bytes: AtomicUsize,
    /// The reply reservation budget, one permit per byte; tokio's semaphore
    /// is fair, which gives the FIFO wait.
    pub(crate) reply_budget: Arc<Semaphore>,
    /// The single large-parse permit, fair as well.
    pub(crate) parse_permit: Arc<Semaphore>,
    /// Bits of the realtime topics in the allow-list.
    pub(crate) realtime_bits: u64,
    next_id: AtomicU64,
}

impl fmt::Debug for DaemonShared {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DaemonShared")
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

impl DaemonShared {
    pub(crate) fn new(bounds: Bounds, realtime_bits: u64) -> Self {
        Self {
            bounds,
            counters: Counters::default(),
            registry: Mutex::new(BTreeMap::new()),
            notification_bytes: AtomicUsize::new(0),
            reply_budget: Arc::new(Semaphore::new(
                bounds.reply_budget.min(Semaphore::MAX_PERMITS),
            )),
            parse_permit: Arc::new(Semaphore::new(1)),
            realtime_bits,
            next_id: AtomicU64::new(1),
        }
    }

    /// Creates a connection record, unless `max_connections` are open.
    pub(crate) fn register(self: &Arc<Self>) -> Option<Arc<ConnShared>> {
        let mut registry = lock(&self.registry);
        if registry.len() >= self.bounds.max_connections {
            return None;
        }
        let id = ConnectionId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let conn = Arc::new(ConnShared::new(id, Arc::downgrade(self)));
        // clone: the registry keeps one handle, the connection task another.
        registry.insert(id, Arc::clone(&conn));
        bump(&self.counters.connections_accepted);
        bump(&self.counters.connections_open);
        Some(conn)
    }

    pub(crate) fn deregister(&self, id: ConnectionId) {
        if lock(&self.registry).remove(&id).is_some() {
            self.counters.connection_closed();
        }
    }

    pub(crate) fn connections(&self) -> Vec<Arc<ConnShared>> {
        // clone: callers act on the connections after releasing the lock.
        lock(&self.registry).values().map(Arc::clone).collect()
    }

    fn connection(&self, id: ConnectionId) -> Option<Arc<ConnShared>> {
        // clone: the handle outlives the registry guard.
        lock(&self.registry).get(&id).map(Arc::clone)
    }

    fn count_close(&self, id: ConnectionId, reason: CloseReason) {
        let counters = &self.counters;
        match reason {
            CloseReason::Eof => bump(&counters.closed_eof),
            CloseReason::OversizeFrame => bump(&counters.closed_oversize_frame),
            CloseReason::Overflow => {
                bump(&counters.closed_overflow);
                tracing::warn!(connection = %id, "closed a connection whose notification backlog overflowed");
            }
            CloseReason::Stall => {
                bump(&counters.closed_stall);
                tracing::warn!(connection = %id, "closed a stalled connection");
            }
            CloseReason::OversizeNotification => {
                tracing::error!(connection = %id, "closed a connection after an oversized notification");
            }
            CloseReason::Poisoned => {
                tracing::error!(connection = %id, "closed a connection whose lock was poisoned");
            }
            CloseReason::SocketError | CloseReason::Shutdown => {
                tracing::debug!(connection = %id, ?reason, "connection closed");
            }
        }
    }

    /// Closes `conn` now, discarding its queue and releasing its budgets.
    /// Returns the notification bytes this call freed (0 when it was
    /// already closed immediately).
    pub(crate) fn close_now(&self, conn: &ConnShared, reason: CloseReason) -> usize {
        let (released, newly) = {
            let mut outbound = conn.outbound();
            let newly = outbound.close().is_none();
            (outbound.close_immediately(reason), newly)
        };
        let Some(released) = released else {
            return 0;
        };
        release(&self.notification_bytes, released);
        conn.backlog.store(0, Ordering::SeqCst);
        if newly {
            self.count_close(conn.id, reason);
        }
        conn.wake_all();
        released
    }

    /// Closes `conn` once its FIFO is flushed.
    pub(crate) fn close_after_flush(&self, conn: &ConnShared, reason: CloseReason) {
        if conn.outbound().close_after_flush(reason) {
            self.count_close(conn.id, reason);
            conn.wake_all();
        }
    }

    /// Writes every frame queued on `conn` from now on in its ASCII form.
    ///
    /// Structural and owned-connection notifications are queued under the
    /// registry lock, so none is converted for the state before the switch
    /// and queued after it. Unsent realtime frames would be written after the
    /// switch, so they are dropped and counted as any lost frame is.
    pub(crate) fn write_ascii(&self, conn: &ConnShared) {
        let _registry = lock(&self.registry);
        let mut outbound = conn.outbound();
        if conn.ascii.swap(true, Ordering::SeqCst) {
            return;
        }
        for topic in outbound.discard_slots() {
            conn.set_dropped(1_u64.checked_shl(topic).unwrap_or(0));
            bump(&self.counters.realtime_dropped);
        }
    }

    /// Queues a reply. Returns `false` if the connection is closed.
    pub(crate) fn push_reply(
        &self,
        conn: &ConnShared,
        bytes: Arc<[u8]>,
        reservation: Option<OwnedSemaphorePermit>,
    ) -> bool {
        let (queued, unwritten) = {
            let mut outbound = conn.outbound();
            (
                outbound.push_reply(bytes, reservation),
                outbound.fifo_bytes(),
            )
        };
        if queued {
            self.counters.observe_unwritten(unwritten);
            conn.writer_wake.notify_one();
        }
        queued
    }

    /// Queues a structural or owned-connection notification on `conn`,
    /// enforcing the per-connection backlog and the daemon-wide cap.
    /// `registry` is the locked registry.
    fn enqueue_notification(
        &self,
        registry: &BTreeMap<ConnectionId, Arc<ConnShared>>,
        conn: &ConnShared,
        bytes: &Arc<[u8]>,
    ) -> bool {
        let bytes = written_form(bytes, conn.is_ascii());
        let length = bytes.len();
        let budget = self.bounds.notification_budget;
        loop {
            let reserved =
                self.notification_bytes
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                        used.checked_add(length).filter(|total| *total <= budget)
                    });
            if reserved.is_ok() {
                break;
            }
            // Over the daemon-wide cap: close the largest backlog now. A
            // half-closed (EOF) connection still holds its backlog, so it
            // stays a candidate. Each pass turns one more connection into an
            // immediate close and frees bytes, or gives up, so the loop is
            // bounded by the registry size.
            let victim = registry
                .values()
                .filter(|candidate| candidate.backlog.load(Ordering::SeqCst) > 0)
                .filter(|candidate| !candidate.is_closed_immediately())
                .max_by_key(|candidate| candidate.backlog.load(Ordering::SeqCst));
            let Some(victim) = victim else {
                self.close_now(conn, CloseReason::Overflow);
                return false;
            };
            let freed = self.close_now(victim, CloseReason::Overflow);
            if victim.id == conn.id {
                return false;
            }
            if freed == 0 {
                self.close_now(conn, CloseReason::Overflow);
                return false;
            }
        }
        let outcome = {
            let mut outbound = conn.outbound();
            let outcome = outbound.push_notification(bytes, self.bounds.notification_backlog);
            if outcome.is_ok() {
                conn.backlog
                    .store(outbound.notification_bytes(), Ordering::SeqCst);
                self.counters.observe_unwritten(outbound.fifo_bytes());
            }
            outcome
        };
        match outcome {
            Ok(()) => {
                conn.writer_wake.notify_one();
                true
            }
            Err(refused) => {
                release(&self.notification_bytes, length);
                if refused == Refused::Backlog {
                    self.close_now(conn, CloseReason::Overflow);
                }
                false
            }
        }
    }

    /// Puts a realtime frame in `conn`'s slot and applies the drop rules.
    fn push_realtime(
        &self,
        conn: &ConnShared,
        slot: SlotId,
        bit: u64,
        bytes: &Arc<[u8]>,
    ) -> Delivery {
        let caps = SlotCaps {
            keys: self.bounds.realtime_slots,
            bytes: self.bounds.realtime_slot_bytes,
        };
        let ascii = conn.is_ascii();
        let bytes = written_form(bytes, ascii);
        let outcome = {
            let mut outbound = conn.outbound();
            if conn.is_ascii() == ascii {
                outbound.push_realtime(slot, bytes, caps)
            } else {
                // The connection asked for ASCII since: this form is lost.
                Realtime::Capped { dropped: 1 }
            }
        };
        match outcome {
            Realtime::Queued => {
                conn.writer_wake.notify_one();
                Delivery::Queued
            }
            Realtime::Replaced => {
                conn.set_dropped(bit);
                bump(&self.counters.realtime_dropped);
                conn.writer_wake.notify_one();
                Delivery::Replaced
            }
            Realtime::Capped { dropped } => {
                conn.set_dropped(bit);
                self.counters
                    .realtime_dropped
                    .fetch_add(dropped, Ordering::Relaxed);
                Delivery::Dropped
            }
            Realtime::Closed => Delivery::Closed,
        }
    }

    /// `written` bytes of a FIFO frame reached the socket.
    pub(crate) fn wrote_fifo(&self, conn: &ConnShared, written: usize, notification: bool) {
        let released = {
            let mut outbound = conn.outbound();
            let released = outbound.wrote_fifo(written, notification);
            conn.backlog
                .store(outbound.notification_bytes(), Ordering::SeqCst);
            released
        };
        release(&self.notification_bytes, released);
    }
}

/// What happened to a realtime frame pushed to one connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Delivery {
    /// Queued in an empty slot.
    Queued,
    /// Replaced an unsent frame (counted, drop flag set).
    Replaced,
    /// Dropped by a slot cap or the realtime frame limit (counted, drop
    /// flag set).
    Dropped,
    /// The connection is not subscribed to the topic.
    NotSubscribed,
    /// The connection is closing.
    Closed,
}

/// The owning connection of an owned-connection session has closed; the
/// daemon ends the session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the owning connection is closed")]
pub struct ConnectionClosed;

/// A handle to one connection, for handlers and producers.
pub struct ConnectionHandle<T> {
    conn: Arc<ConnShared>,
    daemon: Arc<DaemonShared>,
    topic: PhantomData<fn() -> T>,
}

impl<T> Clone for ConnectionHandle<T> {
    fn clone(&self) -> Self {
        Self {
            // clone: a handle shares the connection record and daemon state.
            conn: Arc::clone(&self.conn),
            // clone: as above.
            daemon: Arc::clone(&self.daemon),
            topic: PhantomData,
        }
    }
}

impl<T> fmt::Debug for ConnectionHandle<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectionHandle")
            .field("id", &self.conn.id)
            .finish_non_exhaustive()
    }
}

impl<T: Topic> ConnectionHandle<T> {
    pub(crate) const fn new(conn: Arc<ConnShared>, daemon: Arc<DaemonShared>) -> Self {
        Self {
            conn,
            daemon,
            topic: PhantomData,
        }
    }

    /// The connection id.
    #[must_use]
    pub fn id(&self) -> ConnectionId {
        self.conn.id
    }

    /// Whether the connection is still open (not closing).
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.conn.is_closing()
    }

    /// The connection's current topic set.
    #[must_use]
    pub fn topics(&self) -> TopicSet<T> {
        TopicSet::from_bits(self.conn.topic_bits())
    }

    /// Atomically tests and clears the drop flag of `topic`.
    /// A producer calls this on **every** production tick for this
    /// connection; when it returns `true` it sends a full frame on that tick
    /// even if nothing changed.
    #[must_use]
    pub fn take_dropped(&self, topic: T) -> bool {
        self.conn.take_dropped(topic_bit(topic))
    }

    /// Sends a realtime frame to this connection only (a per-connection
    /// selection, `meter.selected`), latest-wins in slot (`topic`, `key`).
    pub fn push_realtime<P: Serialize + ?Sized>(
        &self,
        topic: T,
        key: &str,
        method: &MethodName,
        params: &P,
    ) -> Delivery {
        if topic.class() != TopicClass::Realtime {
            tracing::error!(%method, "a realtime frame was pushed on a non-realtime topic");
            return Delivery::Dropped;
        }
        let bit = topic_bit(topic);
        if self.conn.topic_bits() & bit == 0 {
            return Delivery::NotSubscribed;
        }
        let Some(bytes) = encode_frame(method, params, self.daemon.bounds.realtime_limit()) else {
            bump(&self.daemon.counters.oversize_notifications);
            bump(&self.daemon.counters.realtime_dropped);
            self.conn.set_dropped(bit);
            return Delivery::Dropped;
        };
        self.daemon
            .push_realtime(&self.conn, slot_id(bit, key), bit, &bytes)
    }

    /// Sends an owned-connection notification: FIFO with
    /// replies, never dropped, ≤ 2 MiB. A frame over the limit is a daemon
    /// bug: it is logged and counted and the connection is closed.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionClosed`] when the connection is closing or was
    /// closed by this push (backlog overflow, oversized frame); the daemon
    /// then ends the session.
    pub fn notify_owned<P: Serialize + ?Sized>(
        &self,
        method: &MethodName,
        params: &P,
    ) -> Result<(), ConnectionClosed> {
        let Some(bytes) = encode_frame(method, params, self.daemon.bounds.owned_limit()) else {
            bump(&self.daemon.counters.oversize_notifications);
            self.daemon
                .close_now(&self.conn, CloseReason::OversizeNotification);
            return Err(ConnectionClosed);
        };
        let registry = lock(&self.daemon.registry);
        if self
            .daemon
            .enqueue_notification(&registry, &self.conn, &bytes)
        {
            Ok(())
        } else {
            Err(ConnectionClosed)
        }
    }

    /// The connection-scoped state of type `V`, created with `V::default()`
    /// on first use, or `None` once the connection has closed. It is
    /// dropped when the connection closes; `V` chooses its own
    /// interior mutability.
    #[must_use]
    pub fn slot<V: Any + Send + Sync + Default>(&self) -> Option<Arc<V>> {
        let mut slots = self.conn.slots();
        let entry = slots
            .as_mut()?
            .entry(TypeId::of::<V>())
            .or_insert_with(|| Arc::new(V::default()));
        // clone: the caller gets its own handle on the shared slot.
        Arc::clone(entry).downcast::<V>().ok()
    }
}

/// The daemon's handle to every connection: publishes notifications and
/// reads the counters. Cheap to clone; give one to the engine.
pub struct Hub<T> {
    daemon: Arc<DaemonShared>,
    topic: PhantomData<fn() -> T>,
}

impl<T> Clone for Hub<T> {
    fn clone(&self) -> Self {
        Self {
            // clone: every hub handle shares the daemon state.
            daemon: Arc::clone(&self.daemon),
            topic: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Hub<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Hub").finish_non_exhaustive()
    }
}

impl<T: Topic> Hub<T> {
    pub(crate) const fn new(daemon: Arc<DaemonShared>) -> Self {
        Self {
            daemon,
            topic: PhantomData,
        }
    }

    /// Enqueues a structural notification on every connection subscribed to
    /// `topic`, without awaiting. Call it before the
    /// causing request's reply is produced, so the requester receives it
    /// first. A frame over 64 KiB is a daemon bug: it is logged and counted
    /// and every subscriber is closed so it re-snapshots.
    pub fn publish<P: Serialize + ?Sized>(&self, topic: T, method: &MethodName, params: &P) {
        if topic.class() != TopicClass::Structural {
            tracing::error!(%method, "a structural notification was published on a realtime topic");
            return;
        }
        let bit = topic_bit(topic);
        let frame = encode_frame(method, params, self.daemon.bounds.structural_limit());
        let registry = lock(&self.daemon.registry);
        let subscribers = registry
            .values()
            .filter(|conn| conn.topic_bits() & bit != 0);
        let Some(bytes) = frame else {
            bump(&self.daemon.counters.oversize_notifications);
            for conn in subscribers {
                self.daemon
                    .close_now(conn, CloseReason::OversizeNotification);
            }
            return;
        };
        for conn in subscribers {
            self.daemon.enqueue_notification(&registry, conn, &bytes);
        }
    }

    /// Sends the same realtime frame to every connection subscribed to
    /// `topic`, latest-wins in slot (`topic`, `key`). A frame
    /// over 64 KiB is dropped for every subscriber, counted, and sets their
    /// drop flags.
    pub fn publish_realtime<P: Serialize + ?Sized>(
        &self,
        topic: T,
        key: &str,
        method: &MethodName,
        params: &P,
    ) {
        if topic.class() != TopicClass::Realtime {
            tracing::error!(%method, "a realtime frame was published on a structural topic");
            return;
        }
        let bit = topic_bit(topic);
        let frame = encode_frame(method, params, self.daemon.bounds.realtime_limit());
        let subscribers: Vec<Arc<ConnShared>> = lock(&self.daemon.registry)
            .values()
            .filter(|conn| conn.topic_bits() & bit != 0)
            // clone: frames are pushed after the registry guard is released.
            .map(Arc::clone)
            .collect();
        let Some(bytes) = frame else {
            bump(&self.daemon.counters.oversize_notifications);
            for conn in &subscribers {
                conn.set_dropped(bit);
                bump(&self.daemon.counters.realtime_dropped);
            }
            return;
        };
        for conn in &subscribers {
            self.daemon
                .push_realtime(conn, slot_id(bit, key), bit, &bytes);
        }
    }

    /// Handles to every connection subscribed to `topic`, for producers
    /// whose frames differ per connection.
    #[must_use]
    pub fn subscribers(&self, topic: T) -> Vec<ConnectionHandle<T>> {
        let bit = topic_bit(topic);
        lock(&self.daemon.registry)
            .values()
            .filter(|conn| conn.topic_bits() & bit != 0)
            // clone: each handle keeps the matching record and daemon alive after unlocking.
            .map(|conn| ConnectionHandle::new(Arc::clone(conn), Arc::clone(&self.daemon)))
            .collect()
    }

    /// Whether any connection is subscribed to `topic`: the same answer as
    /// `!subscribers(topic).is_empty()`, read under the registry lock
    /// without building handles.
    #[must_use]
    pub fn has_subscribers(&self, topic: T) -> bool {
        let bit = topic_bit(topic);
        lock(&self.daemon.registry)
            .values()
            .any(|conn| conn.topic_bits() & bit != 0)
    }

    /// The connection `id`, if it is still registered.
    #[must_use]
    pub fn connection(&self, id: ConnectionId) -> Option<ConnectionHandle<T>> {
        self.daemon
            .connection(id)
            // clone: the handle shares the daemon state.
            .map(|conn| ConnectionHandle::new(conn, Arc::clone(&self.daemon)))
    }

    /// The registered connection with this daemon-local numeric id.
    ///
    /// Background producers persist only the numeric owner supplied by an
    /// admitted request. Keeping the reconstruction here avoids exposing a
    /// public constructor for connection identities that callers could use
    /// across daemon instances.
    #[must_use]
    pub fn connection_by_number(&self, id: u64) -> Option<ConnectionHandle<T>> {
        self.connection(ConnectionId(id))
    }

    /// The counters, for `diagnostics.get`.
    #[must_use]
    pub fn counters(&self) -> IpcCounters {
        self.daemon.counters.snapshot()
    }
}

/// Subtracts `amount` from a byte budget, saturating at zero.
fn release(budget: &AtomicUsize, amount: usize) {
    if amount > 0 {
        let _ = budget.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
            Some(used.saturating_sub(amount))
        });
    }
}

fn slot_id(topic_bit: u64, key: &str) -> SlotId {
    SlotId {
        topic: topic_bit.trailing_zeros(),
        key: key.into(),
    }
}

/// The bytes of `frame` as a connection is sent them: shared with the other
/// recipients unless `ascii` asks for a form that differs.
fn written_form(frame: &Arc<[u8]>, ascii: bool) -> Arc<[u8]> {
    if ascii && let Cow::Owned(converted) = ascii_frame(frame) {
        return Arc::from(converted);
    }
    Arc::clone(frame) // clone: the frame is shared by every recipient's queue.
}

/// Encodes a notification frame within `limit`, logging why it could not.
fn encode_frame<P: Serialize + ?Sized>(
    method: &MethodName,
    params: &P,
    limit: FrameLimit,
) -> Option<Arc<[u8]>> {
    match encode_notification(method, params, limit) {
        Ok(frame) => Some(Arc::from(frame)),
        Err(error) => {
            tracing::error!(%method, %error, "notification not sent");
            None
        }
    }
}

#[cfg(test)]
mod impl_tests;
