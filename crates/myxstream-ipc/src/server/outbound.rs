//! One connection's outbound path: an ordered FIFO
//! of replies, structural and owned-connection notifications, accounted in
//! bytes, plus latest-wins realtime slots. Pure state; the connection's
//! writer and the producers drive it under one short-lived lock.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use tokio::sync::OwnedSemaphorePermit;

/// Why a connection closed. The first reason wins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseReason {
    /// The client half-closed or closed (`closedEof`).
    Eof,
    /// An oversized request frame was answered (`closedOversizeFrame`).
    OversizeFrame,
    /// A notification backlog or the daemon-wide cap (`closedOverflow`).
    Overflow,
    /// The stall window or the incomplete-frame rule (`closedStall`).
    Stall,
    /// A structural or owned-connection notification over its limit.
    OversizeNotification,
    /// The socket failed (reset, broken pipe).
    SocketError,
    /// A panic poisoned the connection's lock.
    Poisoned,
    /// The daemon is shutting down.
    Shutdown,
}

/// How a connection closes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseMode {
    /// Flush the FIFO, then close (EOF, oversized request).
    AfterFlush,
    /// Discard everything and close now.
    Immediate,
}

/// A realtime slot: one per (topic index, slot key).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SlotId {
    pub(crate) topic: u32,
    pub(crate) key: Box<str>,
}

/// A FIFO frame.
#[derive(Debug)]
pub(crate) struct FifoFrame {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) notification: bool,
    /// A reply's share of the daemon's reply reservation, released as its
    /// bytes are written.
    pub(crate) reservation: Option<OwnedSemaphorePermit>,
}

/// What the writer does next.
#[derive(Debug)]
pub(crate) enum Next {
    /// Write this FIFO frame.
    Fifo(FifoFrame),
    /// Write this realtime frame (only when the FIFO is empty).
    Realtime(Arc<[u8]>),
    /// Nothing to write; wait.
    Idle,
    /// Close after flush, and the FIFO is flushed.
    Flushed,
    /// Closed immediately.
    Closed,
}

/// The result of a realtime push.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Realtime {
    /// Filled an empty slot.
    Queued,
    /// Replaced an unsent frame: one dropped frame.
    Replaced,
    /// Refused by the slot-count or slot-byte cap; `dropped` frames were
    /// lost (the new one, and the superseded unsent one if any).
    Capped { dropped: u64 },
    /// The connection is closing; nothing was queued.
    Closed,
}

/// Why a notification could not be queued.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Refused {
    /// The connection is closing.
    Closed,
    /// The frame would push the notification backlog past its bound.
    Backlog,
}

/// The per-connection caps on realtime slots.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotCaps {
    pub(crate) keys: usize,
    pub(crate) bytes: usize,
}

/// The outbound state of one connection.
#[derive(Debug, Default)]
pub(crate) struct Outbound {
    fifo: VecDeque<FifoFrame>,
    /// Unwritten FIFO bytes, including the frame the writer is writing.
    fifo_bytes: usize,
    /// The notification share of `fifo_bytes`.
    notification_bytes: usize,
    slots: HashMap<SlotId, Arc<[u8]>>,
    /// Filled slots, oldest-filled first.
    slot_order: VecDeque<SlotId>,
    /// Bytes in slots, including the realtime frame being written.
    slot_bytes: usize,
    close: Option<(CloseMode, CloseReason)>,
}

impl Outbound {
    /// Unwritten FIFO bytes (the read gate and the realtime rule).
    pub(crate) const fn fifo_bytes(&self) -> usize {
        self.fifo_bytes
    }

    /// Unwritten notification bytes.
    pub(crate) const fn notification_bytes(&self) -> usize {
        self.notification_bytes
    }

    /// The close state.
    pub(crate) const fn close(&self) -> Option<(CloseMode, CloseReason)> {
        self.close
    }

    /// Queues a reply. Returns `false` (dropping it and its reservation)
    /// when the connection is closed.
    pub(crate) fn push_reply(
        &mut self,
        bytes: Arc<[u8]>,
        reservation: Option<OwnedSemaphorePermit>,
    ) -> bool {
        if matches!(self.close, Some((CloseMode::Immediate, _))) {
            return false;
        }
        self.fifo_bytes = self.fifo_bytes.saturating_add(bytes.len());
        self.fifo.push_back(FifoFrame {
            bytes,
            notification: false,
            reservation,
        });
        true
    }

    /// Queues a structural or owned-connection notification, refusing it
    /// when the backlog would exceed `backlog` bytes.
    ///
    /// A connection closing after flush still receives notifications: the
    /// flush delivers everything enqueued before the close completes.
    pub(crate) fn push_notification(
        &mut self,
        bytes: Arc<[u8]>,
        backlog: usize,
    ) -> Result<(), Refused> {
        if matches!(self.close, Some((CloseMode::Immediate, _))) {
            return Err(Refused::Closed);
        }
        let notification_bytes = self.notification_bytes.saturating_add(bytes.len());
        if notification_bytes > backlog {
            return Err(Refused::Backlog);
        }
        self.notification_bytes = notification_bytes;
        self.fifo_bytes = self.fifo_bytes.saturating_add(bytes.len());
        self.fifo.push_back(FifoFrame {
            bytes,
            notification: true,
            reservation: None,
        });
        Ok(())
    }

    /// Puts the newest realtime frame into its slot.
    pub(crate) fn push_realtime(
        &mut self,
        slot: SlotId,
        bytes: Arc<[u8]>,
        caps: SlotCaps,
    ) -> Realtime {
        if self.close.is_some() {
            return Realtime::Closed;
        }
        let old = self.slots.get(&slot).map_or(0, |frame| frame.len());
        let after = self
            .slot_bytes
            .saturating_sub(old)
            .saturating_add(bytes.len());
        let is_new = !self.slots.contains_key(&slot);
        if is_new && self.slots.len() >= caps.keys {
            return Realtime::Capped { dropped: 1 };
        }
        if after > caps.bytes {
            // The unsent frame is stale either way: a client must never
            // receive it once a newer one existed.
            if self.slots.remove(&slot).is_some() {
                self.slot_order.retain(|filled| *filled != slot);
                self.slot_bytes = self.slot_bytes.saturating_sub(old);
                return Realtime::Capped { dropped: 2 };
            }
            return Realtime::Capped { dropped: 1 };
        }
        self.slot_bytes = after;
        if is_new {
            // clone: the slot id is both the map key and the fill-order entry.
            self.slot_order.push_back(slot.clone());
            self.slots.insert(slot, bytes);
            Realtime::Queued
        } else {
            self.slots.insert(slot, bytes);
            Realtime::Replaced
        }
    }

    /// The writer's next frame: FIFO first; realtime only when the FIFO has
    /// no unwritten bytes, oldest-filled slot first.
    pub(crate) fn take_next(&mut self) -> Next {
        match self.close {
            Some((CloseMode::Immediate, _)) => return Next::Closed,
            Some((CloseMode::AfterFlush, _)) if self.fifo.is_empty() => return Next::Flushed,
            _ => {}
        }
        if let Some(frame) = self.fifo.pop_front() {
            return Next::Fifo(frame);
        }
        if self.fifo_bytes == 0 {
            while let Some(slot) = self.slot_order.pop_front() {
                if let Some(frame) = self.slots.remove(&slot) {
                    // Its bytes stay counted until written.
                    return Next::Realtime(frame);
                }
            }
        }
        Next::Idle
    }

    /// `written` bytes of a FIFO frame reached the socket. Returns the
    /// notification bytes released (for the daemon-wide budget).
    pub(crate) fn wrote_fifo(&mut self, written: usize, notification: bool) -> usize {
        if matches!(self.close, Some((CloseMode::Immediate, _))) {
            return 0;
        }
        self.fifo_bytes = self.fifo_bytes.saturating_sub(written);
        if notification {
            let released = written.min(self.notification_bytes);
            self.notification_bytes = self.notification_bytes.saturating_sub(released);
            released
        } else {
            0
        }
    }

    /// A realtime frame of `length` bytes was written completely.
    pub(crate) fn wrote_realtime(&mut self, length: usize) {
        self.slot_bytes = self.slot_bytes.saturating_sub(length);
    }

    /// Closes after flush, unless already closing. Returns whether this
    /// call set the close.
    pub(crate) fn close_after_flush(&mut self, reason: CloseReason) -> bool {
        if self.close.is_some() {
            return false;
        }
        self.close = Some((CloseMode::AfterFlush, reason));
        self.discard_slots();
        true
    }

    /// Drops every unsent realtime frame. Returns their topic index each.
    pub(crate) fn discard_slots(&mut self) -> Vec<u32> {
        self.slot_order.clear();
        let mut topics = Vec::with_capacity(self.slots.len());
        for (slot, frame) in self.slots.drain() {
            // A frame that is being written stays counted until it is.
            self.slot_bytes = self.slot_bytes.saturating_sub(frame.len());
            topics.push(slot.topic);
        }
        topics
    }

    /// Closes now and discards every queued frame (their reservations are
    /// released). Returns the notification bytes released, or `None` if it
    /// was already closed immediately. An earlier after-flush close keeps
    /// its reason.
    pub(crate) fn close_immediately(&mut self, reason: CloseReason) -> Option<usize> {
        let reason = match self.close {
            Some((CloseMode::Immediate, _)) => return None,
            Some((CloseMode::AfterFlush, earlier)) => earlier,
            None => reason,
        };
        self.close = Some((CloseMode::Immediate, reason));
        self.fifo.clear();
        self.slots.clear();
        self.slot_order.clear();
        self.fifo_bytes = 0;
        self.slot_bytes = 0;
        Some(std::mem::take(&mut self.notification_bytes))
    }
}

#[cfg(test)]
mod tests;
