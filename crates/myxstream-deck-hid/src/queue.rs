//! The bounded, coalescing write queue.
//!
//! One slot per `(operation, serial, region)`. A newer submission for a
//! queued slot replaces its command in place and keeps the slot's position;
//! a new slot beyond the capacity is refused. Each slot has a class:
//! every interactive slot is written before any level slot, and
//! within a class the wire order is FIFO by first submission. An
//! interactive submission for a queued level slot moves it to the end of
//! the interactive order; a level submission never demotes a queued
//! interactive slot.

use std::collections::{HashMap, VecDeque};

use crate::framing::TouchRegion;
use crate::worker::Serial;

/// The coalescing identity of a queued write.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum SlotKey {
    Key(Serial, u8),
    Touch(Serial, TouchRegion),
    Window(Serial),
    Colour(Serial, u8),
    Brightness(Serial),
}

impl SlotKey {
    pub(crate) fn serial(&self) -> &Serial {
        match self {
            Self::Key(serial, _)
            | Self::Touch(serial, _)
            | Self::Window(serial)
            | Self::Colour(serial, _)
            | Self::Brightness(serial) => serial,
        }
    }
}

/// What a queued slot will write.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Payload {
    /// An encoded key image, or `None` for the model's blank.
    Key(Option<Vec<u8>>),
    /// An encoded touch-strip image.
    Touch(Vec<u8>),
    /// An encoded independent-window image.
    Window(Vec<u8>),
    /// A touch-key RGB colour.
    Colour([u8; 3]),
    /// A brightness percentage.
    Brightness(u8),
}

/// A queued write bound to the device generation it was submitted for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Command {
    pub(crate) generation: u64,
    pub(crate) payload: Payload,
}

/// The writer-queue class of a submission (interactive writes go
/// ahead of level frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteClass {
    /// Every write a user or the deck's state change asks for.
    #[default]
    Interactive,
    /// A touch-region write that only redraws a live audio level.
    Level,
}

/// The outcome of a submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queued {
    /// A new slot was appended.
    Appended,
    /// An existing slot's command was replaced in place.
    Coalesced,
    /// The slot is new and the queue already holds `capacity` slots.
    Full,
}

#[derive(Debug)]
pub(crate) struct PendingQueue {
    capacity: usize,
    /// Interactive slots, oldest first.
    order: VecDeque<SlotKey>,
    /// Level slots, oldest first; written only while `order` is empty.
    level_order: VecDeque<SlotKey>,
    pending: HashMap<SlotKey, (Command, WriteClass)>,
}

impl PendingQueue {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            level_order: VecDeque::new(),
            pending: HashMap::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// Whether `slot` is queued, so a submission for it would coalesce.
    pub(crate) fn contains(&self, slot: &SlotKey) -> bool {
        self.pending.contains_key(slot)
    }

    /// Moves queued brightness 0 immediately before this device's first
    /// visual slot, including a Neo touch-key colour. Sleep uses this before
    /// blank submissions so slots which coalesce in older positions still
    /// reach the device after the panel is dark.
    pub(crate) fn brightness_before_images(&mut self, serial: &Serial) {
        let brightness = SlotKey::Brightness(serial.clone()); // clone: the lookup owns the queue key.
        if !matches!(
            self.pending.get(&brightness),
            Some((
                Command {
                    payload: Payload::Brightness(0),
                    ..
                },
                WriteClass::Interactive
            ))
        ) {
            return;
        }
        self.order.retain(|slot| *slot != brightness);
        let before = self
            .order
            .iter()
            .position(|slot| slot.serial() == serial)
            .unwrap_or(self.order.len());
        self.order.insert(before, brightness);
    }

    pub(crate) fn submit_as(
        &mut self,
        slot: SlotKey,
        command: Command,
        class: WriteClass,
    ) -> Queued {
        if let Some((queued, queued_class)) = self.pending.get_mut(&slot) {
            *queued = command;
            if *queued_class == WriteClass::Level && class == WriteClass::Interactive {
                *queued_class = WriteClass::Interactive;
                self.level_order.retain(|level| *level != slot);
                self.order.push_back(slot);
            }
            return Queued::Coalesced;
        }
        if self.pending.len() >= self.capacity {
            return Queued::Full;
        }
        // clone: the slot key is both the order entry and the map key.
        let entry = slot.clone();
        match class {
            WriteClass::Interactive => self.order.push_back(entry),
            WriteClass::Level => self.level_order.push_back(entry),
        }
        self.pending.insert(slot, (command, class));
        Queued::Appended
    }

    /// The oldest interactive slot, or else the oldest level slot, with its
    /// latest command.
    pub(crate) fn pop(&mut self) -> Option<(SlotKey, Command)> {
        while let Some(slot) = self
            .order
            .pop_front()
            .or_else(|| self.level_order.pop_front())
        {
            if let Some((command, _)) = self.pending.remove(&slot) {
                return Some((slot, command));
            }
        }
        None
    }

    /// Drops every queued write for one device generation.
    pub(crate) fn purge(&mut self, serial: &Serial, generation: u64) {
        self.pending.retain(|slot, (command, _)| {
            !(slot.serial() == serial && command.generation == generation)
        });
        let pending = &self.pending;
        self.order.retain(|slot| pending.contains_key(slot));
        self.level_order.retain(|slot| pending.contains_key(slot));
    }

    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.level_order.clear();
        self.pending.clear();
    }
}

#[cfg(test)]
mod impl_tests;
