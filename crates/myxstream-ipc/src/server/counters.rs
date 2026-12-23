//! The counters, shared lock-free by every connection task.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::dto::system::IpcCounters;
use crate::types::Count;

/// One counter per diagnostics member. Relaxed ordering is enough: each
/// counter is independent and only ever read as a diagnostics snapshot.
#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) connections_accepted: AtomicU64,
    pub(crate) peer_refused: AtomicU64,
    pub(crate) connections_rejected: AtomicU64,
    pub(crate) connections_open: AtomicU64,
    pub(crate) closed_eof: AtomicU64,
    pub(crate) closed_overflow: AtomicU64,
    pub(crate) closed_stall: AtomicU64,
    pub(crate) closed_oversize_frame: AtomicU64,
    pub(crate) realtime_dropped: AtomicU64,
    pub(crate) oversize_replies: AtomicU64,
    pub(crate) oversize_notifications: AtomicU64,
    pub(crate) max_unwritten_bytes: AtomicU64,
}

/// Adds one to `counter`.
pub(crate) fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

impl Counters {
    /// Records `bytes` unwritten on one connection.
    pub(crate) fn observe_unwritten(&self, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.max_unwritten_bytes.fetch_max(bytes, Ordering::Relaxed);
    }

    /// One less open connection.
    pub(crate) fn connection_closed(&self) {
        // `fetch_update` never underflows even if a close were counted twice.
        let _ = self
            .connections_open
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |open| {
                open.checked_sub(1)
            });
    }

    /// The wire snapshot. A counter past `2^53 − 1` reads as `2^53 − 1`.
    pub(crate) fn snapshot(&self) -> IpcCounters {
        let read =
            |counter: &AtomicU64| Count::new(counter.load(Ordering::Relaxed)).unwrap_or(Count::MAX);
        IpcCounters {
            connections_accepted: read(&self.connections_accepted),
            peer_refused: read(&self.peer_refused),
            connections_rejected: read(&self.connections_rejected),
            connections_open: read(&self.connections_open),
            closed_eof: read(&self.closed_eof),
            closed_overflow: read(&self.closed_overflow),
            closed_stall: read(&self.closed_stall),
            closed_oversize_frame: read(&self.closed_oversize_frame),
            realtime_dropped: read(&self.realtime_dropped),
            oversize_replies: read(&self.oversize_replies),
            oversize_notifications: read(&self.oversize_notifications),
            max_unwritten_bytes: read(&self.max_unwritten_bytes),
        }
    }
}
