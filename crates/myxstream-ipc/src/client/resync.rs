//! Snapshot and notification reconciliation.
//!
//! [`Resync`] is a pure state machine a link drives: it never sends. The
//! link tells it when it sends a covering snapshot, hands it every
//! structural notification with the snapshot that covers it, and applies
//! what it returns. One `Resync` belongs to one connection; a reconnect
//! starts a new one.
//!
//! The covering snapshot is a key `K` chosen by the daemon's DTO unit, for
//! example audiod `mixer.snapshot` for topics `mixer`, `profiles`,
//! `devices` and `streams`, or deckd `deck.authoring.get` per device
//! Realtime topics are never given to it.

use std::collections::HashMap;
use std::hash::Hash;
use std::mem;

use crate::types::Revision;

/// At most this many notifications are buffered per covering
/// snapshot.
pub const BUFFER_MAX_NOTIFICATIONS: usize = 4_096;
/// At most this many received frame bytes are buffered per
/// covering snapshot.
pub const BUFFER_MAX_BYTES: usize = 4 * 1_024 * 1_024;

/// What to do with one structural notification.
#[derive(Debug, Eq, PartialEq)]
pub enum Step<N> {
    /// Apply it now.
    Apply(N),
    /// Held until its covering snapshot's reply is applied.
    Buffered,
    /// Already included in the applied snapshot: ignore it.
    Stale,
    /// No covering snapshot has been requested on this connection: ignore
    /// it, the snapshot will include it (the `deck.iconPack` rule).
    Ignored,
    /// The buffer bound was hit, or the revision went backwards
    /// while the snapshot was in flight. The buffer is discarded and the
    /// snapshot is sent again when its reply arrives ([`Applied::resend`]).
    Overflowed,
    /// Its revision is below one already seen on this connection, which a
    /// daemon never does, and the snapshot was applied: send
    /// the covering snapshot again now; the helper is already waiting for
    /// it.
    Resnapshot,
}

/// What to do after applying a covering snapshot's reply.
#[derive(Debug, Eq, PartialEq)]
#[must_use = "replay the buffered notifications and honour `resend`"]
pub struct Applied<N> {
    /// The buffered notifications newer than the snapshot, in arrival
    /// order. Apply them after the snapshot.
    pub replay: Vec<N>,
    /// Send the same snapshot request again now (a buffer overflow, or a
    /// gap reported while it was in flight). The helper is already waiting
    /// for it.
    pub resend: bool,
}

#[derive(Debug)]
enum Slot<N> {
    /// Requested; the reply has not been applied.
    InFlight {
        /// Held notifications with their revisions, in arrival order.
        buffer: Vec<(Revision, N)>,
        bytes: usize,
        overflowed: bool,
        rerun: bool,
    },
    /// The snapshot at `revision` is applied.
    Applied { revision: Revision },
}

impl<N> Slot<N> {
    const fn in_flight() -> Self {
        Self::InFlight {
            buffer: Vec::new(),
            bytes: 0,
            overflowed: false,
            rerun: false,
        }
    }
}

/// The reconciliation rules for the covering snapshots of one connection.
#[derive(Debug)]
pub struct Resync<K, N> {
    slots: HashMap<K, Slot<N>>,
    last_seen: Option<Revision>,
}

impl<K: Eq + Hash, N> Default for Resync<K, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash, N> Resync<K, N> {
    /// A fresh connection: no snapshot requested.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: HashMap::new(),
            last_seen: None,
        }
    }

    /// Records that the caller wants the covering snapshot `key`, for the
    /// initial resync or a gap (a newly subscribed
    /// structural topic, [`super::Event::ResyncRequired`], an
    /// invalidate-shape notification). Returns `true` when the caller must
    /// send the request now; `false` when one is already in flight, in
    /// which case it is sent again after that reply (single-flight with one
    /// pending re-run).
    ///
    /// A `true` (and an [`Applied::resend`] or [`Step::Resnapshot`]) means
    /// the slot now waits for a reply. If that reply never reaches
    /// [`Resync::snapshot`] (an error reply, a timeout, a dropped call),
    /// call [`Resync::abandon`]; otherwise the slot stays in flight, every
    /// later `request` returns `false` and the topic is wedged.
    #[must_use = "send the snapshot request when this returns true"]
    pub fn request(&mut self, key: K) -> bool {
        match self.slots.get_mut(&key) {
            Some(Slot::InFlight { rerun, .. }) => {
                *rerun = true;
                false
            }
            Some(slot @ Slot::Applied { .. }) => {
                *slot = Slot::in_flight();
                true
            }
            None => {
                self.slots.insert(key, Slot::in_flight());
                true
            }
        }
    }

    /// Admits one structural notification of covering snapshot `key` with
    /// its `revision` and received frame size.
    #[must_use = "apply, drop or re-snapshot as the step says"]
    pub fn notification(
        &mut self,
        key: &K,
        revision: Revision,
        frame_bytes: usize,
        item: N,
    ) -> Step<N> {
        let backwards = self.last_seen.is_some_and(|last| revision < last);
        if !backwards {
            self.last_seen = Some(revision);
        }
        let Some(slot) = self.slots.get_mut(key) else {
            return Step::Ignored;
        };
        if backwards {
            tracing::warn!(
                revision = revision.get(),
                "structural revision went backwards; re-snapshot"
            );
            return match slot {
                // The reply in flight may predate the anomaly: discard the
                // buffer and send the snapshot again after it arrives.
                Slot::InFlight {
                    buffer,
                    bytes,
                    overflowed,
                    ..
                } => {
                    *buffer = Vec::new();
                    *bytes = 0;
                    *overflowed = true;
                    Step::Overflowed
                }
                Slot::Applied { .. } => {
                    *slot = Slot::in_flight();
                    Step::Resnapshot
                }
            };
        }
        match slot {
            Slot::Applied { revision: applied } => {
                if revision > *applied {
                    Step::Apply(item)
                } else {
                    Step::Stale
                }
            }
            Slot::InFlight {
                overflowed: true, ..
            } => Step::Overflowed,
            Slot::InFlight {
                buffer,
                bytes,
                overflowed,
                ..
            } => {
                let new_bytes = bytes.saturating_add(frame_bytes);
                if buffer.len() >= BUFFER_MAX_NOTIFICATIONS || new_bytes > BUFFER_MAX_BYTES {
                    tracing::warn!(
                        buffered = buffer.len(),
                        bytes = *bytes,
                        "snapshot buffer bound reached; the snapshot will be re-sent"
                    );
                    *buffer = Vec::new();
                    *bytes = 0;
                    *overflowed = true;
                    Step::Overflowed
                } else {
                    buffer.push((revision, item));
                    *bytes = new_bytes;
                    Step::Buffered
                }
            }
        }
    }

    /// Applies the reply of covering snapshot `key`, taken at `revision`:
    /// returns the buffered notifications to apply after it, and
    /// whether to send the request again. The result is `#[must_use]`.
    pub fn snapshot(&mut self, key: K, revision: Revision) -> Applied<N> {
        let slot = self.slots.entry(key).or_insert(Slot::Applied { revision });
        let previous = mem::replace(slot, Slot::Applied { revision });
        let (buffer, overflowed, rerun) = match previous {
            Slot::InFlight {
                buffer,
                overflowed,
                rerun,
                ..
            } => (buffer, overflowed, rerun),
            Slot::Applied { .. } => (Vec::new(), false, false),
        };
        // Rule 2 on the buffer: only what the snapshot does not include.
        let replay = buffer
            .into_iter()
            .filter_map(|(held, item)| (held > revision).then_some(item))
            .collect();
        let resend = overflowed || rerun;
        if resend {
            // The caller sends the request again now; buffer behind it.
            *slot = Slot::in_flight();
        }
        Applied { replay, resend }
    }

    /// The snapshot request for `key` failed or its reply is lost (error
    /// reply, timeout, dropped call): its buffer is dropped and nothing is
    /// waiting, so the next [`Resync::request`] returns `true`.
    pub fn abandon(&mut self, key: &K) {
        self.slots.remove(key);
    }

    /// The revision of the applied snapshot `key`, if any.
    #[must_use]
    pub fn applied_revision(&self, key: &K) -> Option<Revision> {
        match self.slots.get(key) {
            Some(Slot::Applied { revision }) => Some(*revision),
            Some(Slot::InFlight { .. }) | None => None,
        }
    }

    /// Whether `key` is requested and not yet applied.
    #[must_use]
    pub fn in_flight(&self, key: &K) -> bool {
        matches!(self.slots.get(key), Some(Slot::InFlight { .. }))
    }

    /// Forgets everything (a reconnect re-snapshots all).
    pub fn reset(&mut self) {
        self.slots.clear();
        self.last_seen = None;
    }
}

/// Per entity, the revision of the state applied.
///
/// A notification or a mutation reply carrying an entity applies only if
/// its `revision` is at least the entity's (equal is allowed: one commit
/// can produce several notifications and its reply carries the same
/// state). This discards a late reply that a newer commit's notification
/// already overtook. Removals are recorded too, so a late reply cannot
/// resurrect a removed entity. Entries live until the next snapshot.
#[derive(Debug)]
pub struct EntityRevisions<E> {
    floor: Revision,
    entities: HashMap<E, Revision>,
}

impl<E: Eq + Hash> Default for EntityRevisions<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: Eq + Hash> EntityRevisions<E> {
    /// Nothing applied yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            floor: Revision::ZERO,
            entities: HashMap::new(),
        }
    }

    /// A snapshot at `revision` replaced every entity it covers.
    pub fn snapshot(&mut self, revision: Revision) {
        self.floor = revision;
        self.entities.clear();
    }

    /// Whether an upsert or removal of `entity` at `revision` applies;
    /// records `revision` for the entity when it does.
    pub fn admit(&mut self, entity: E, revision: Revision) -> bool {
        let current = self.entities.get(&entity).copied().unwrap_or(self.floor);
        if revision < current {
            return false;
        }
        self.entities.insert(entity, revision);
        true
    }
}

#[cfg(test)]
mod tests;
