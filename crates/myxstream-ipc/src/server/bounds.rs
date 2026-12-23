//! The server's numeric bounds, in one place.

use std::time::Duration;

use crate::limits::{Channel, FREE_PARSE_BYTES, FrameLimit};

const KIB: usize = 1_024;
const MIB: usize = 1_024 * KIB;

/// Every bound the server enforces for one daemon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Bounds {
    /// `maxFrameBytes`: replies and notifications; also the read gate.
    pub(crate) max_frame: FrameLimit,
    /// `maxRequestBytes`: request frames.
    pub(crate) max_request: FrameLimit,
    /// Daemon-specific realtime notification frame limit.
    realtime_frame: FrameLimit,
    /// Daemon-wide reply reservation budget: 16 × `maxFrameBytes`.
    pub(crate) reply_budget: usize,
    /// Reserved when the first byte of a frame arrives.
    pub(crate) first_byte_reservation: usize,
    /// Daemon-wide unwritten notification bytes: 64 MiB.
    pub(crate) notification_budget: usize,
    /// Per-connection unwritten notification bytes: 4 MiB.
    pub(crate) notification_backlog: usize,
    /// Per-connection realtime slot bytes: 256 KiB.
    pub(crate) realtime_slot_bytes: usize,
    /// Per-connection realtime slot keys: 512.
    pub(crate) realtime_slots: usize,
    /// Connections per daemon: 128.
    pub(crate) max_connections: usize,
    /// The stall window: 10 s.
    pub(crate) stall: Duration,
    /// Reading time allowed for one incomplete request frame: 10 s.
    pub(crate) incomplete_frame: Duration,
    /// `SO_SNDBUF` requested while any realtime topic is subscribed.
    pub(crate) realtime_send_buffer: usize,
    /// Bytes read from a socket at a time; equal to the free-parse bound so
    /// bytes read past the end of one frame never exceed it.
    pub(crate) read_chunk: usize,
}

impl Bounds {
    /// The bounds of a daemon serving `channel`.
    pub(crate) const fn for_channel(channel: Channel) -> Self {
        let max_frame = channel.max_frame_bytes();
        let realtime_frame = match channel {
            Channel::Deckd => FrameLimit::DECKD_REALTIME_NOTIFICATION,
            Channel::Audiod | Channel::InspectorHelper => FrameLimit::REALTIME_NOTIFICATION,
        };
        Self {
            max_frame,
            max_request: channel.max_request_bytes(),
            realtime_frame,
            reply_budget: max_frame.get().saturating_mul(16),
            first_byte_reservation: 64 * KIB,
            notification_budget: 64 * MIB,
            notification_backlog: 4 * MIB,
            realtime_slot_bytes: 256 * KIB,
            realtime_slots: 512,
            max_connections: 128,
            stall: Duration::from_secs(10),
            incomplete_frame: Duration::from_secs(10),
            realtime_send_buffer: 16 * KIB,
            read_chunk: FREE_PARSE_BYTES,
        }
    }

    /// The structural notification frame limit.
    pub(crate) fn structural_limit(&self) -> FrameLimit {
        self.max_frame.min(FrameLimit::STRUCTURAL_NOTIFICATION)
    }

    /// The owned-connection notification frame limit.
    pub(crate) fn owned_limit(&self) -> FrameLimit {
        self.max_frame
            .min(FrameLimit::OWNED_CONNECTION_NOTIFICATION)
    }

    /// The realtime notification frame limit.
    pub(crate) fn realtime_limit(&self) -> FrameLimit {
        self.max_frame.min(self.realtime_frame)
    }
}

#[cfg(test)]
mod tests;
