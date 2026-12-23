//! The sans-I/O session core: frame decoder → firewall.
//! It owns no socket,
//! task or clock; the session task feeds it bytes and times, and the fuzz
//! targets drive it directly.

use std::time::Instant;

use myxstream_core::secret::Secret;

use crate::protocol::firewall::{EndReason, Firewall, Message, Verdict};
use crate::protocol::inbound::Inbound;
use crate::protocol::ws::{
    FrameDecoder, WsEvent, encode_close_echo, encode_host_close, encode_pong,
};

/// Why a session ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionEnd {
    /// A failed or missing registration: the host ended
    /// it, an expected stop that is never counted toward the restart budget.
    Registration,
    /// A frame error a conforming WebSocket server also closes on (unmasked
    /// frame, RSV bits, invalid UTF-8, the 64 MiB cap): an expected stop.
    FrameError,
    /// The plugin sent a close frame.
    PeerClosed,
    /// The plugin's stream ended or failed (the plugin disconnected).
    StreamEnded,
    /// The host closed it (the stop sequence).
    HostClosed,
    /// A message to the plugin could not be finished within 2 s of reaching
    /// the head of the queue: the plugin stopped reading, and the stream
    /// cannot carry a cut frame. A stream failure, not an expected stop:
    /// the unit is stopped through the ordinary stop sequence and the failure
    /// is `plugin_exited`.
    SendStalled,
}

impl SessionEnd {
    /// Whether the host itself ended the session (such an end
    /// is an expected stop, outside the restart budget).
    #[must_use]
    pub const fn host_ended(self) -> bool {
        matches!(
            self,
            Self::Registration | Self::FrameError | Self::HostClosed
        )
    }

    /// The wire `FailureCode` an end the host did not choose
    /// reports, or `None` for an expected stop. A plugin's close, an ended
    /// stream and a stalled send report `plugin-exited`.
    #[must_use]
    pub const fn failure_code(self) -> Option<&'static str> {
        if self.host_ended() {
            None
        } else {
            Some("plugin_exited")
        }
    }
}

/// One thing the core asks of its task.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CoreEvent {
    /// Bytes to write to the plugin.
    Write(Vec<u8>),
    /// The plugin registered.
    Registered,
    /// An admitted command.
    Accepted(Inbound, u32),
    /// A recognised, unprovided capability.
    NotProvided(&'static str),
    /// The session ended; nothing more is read.
    Ended(SessionEnd),
}

/// One plugin connection's protocol state.
#[derive(Debug)]
pub(crate) struct SessionCore {
    decoder: FrameDecoder,
    firewall: Firewall,
    ended: Option<SessionEnd>,
}

impl SessionCore {
    /// A loopback connection that has already exchanged HTTP upgrade headers.
    pub(crate) fn upgraded(token: Secret<String>, started: Instant, decoder: FrameDecoder) -> Self {
        Self {
            decoder,
            firewall: Firewall::new(token, started),
            ended: None,
        }
    }

    /// Why the session ended, once it has.
    pub(crate) const fn ended(&self) -> Option<SessionEnd> {
        self.ended
    }

    /// The firewall (context table, counters).
    pub(crate) const fn firewall(&self) -> &Firewall {
        &self.firewall
    }

    /// The firewall, to admit, retire or mark contexts.
    pub(crate) fn firewall_mut(&mut self) -> &mut Firewall {
        &mut self.firewall
    }

    /// Ends the session from the host side (no close frame is written: the
    /// task writes the host close itself).
    pub(crate) fn end(&mut self, end: SessionEnd, out: &mut Vec<CoreEvent>) {
        if self.ended.is_none() {
            self.ended = Some(end);
            out.push(CoreEvent::Ended(end));
        }
    }

    /// The registration window passed with nothing registered.
    pub(crate) fn expire_registration(&mut self, now: Instant, out: &mut Vec<CoreEvent>) {
        if self.ended.is_none() && self.firewall.registration_expired(now) {
            out.push(CoreEvent::Write(encode_host_close()));
            self.end(SessionEnd::Registration, out);
        }
    }

    /// Feeds bytes read from the plugin at `now`.
    pub(crate) fn receive(&mut self, bytes: &[u8], now: Instant, out: &mut Vec<CoreEvent>) {
        if self.ended.is_some() {
            return;
        }
        let mut events = Vec::new();
        self.decoder.decode(bytes, &mut events);
        self.receive_frames(events, now, out);
    }

    /// Applies decoded frames, including those read during TCP admission.
    pub(crate) fn receive_frames(
        &mut self,
        events: Vec<WsEvent>,
        now: Instant,
        out: &mut Vec<CoreEvent>,
    ) {
        for event in events {
            if self.ended.is_some() {
                break;
            }
            let verdict = match &event {
                WsEvent::Text(text) => self.firewall.inspect(Message::Text(text), now),
                WsEvent::Dropped(drop) => self.firewall.inspect(Message::Dropped(*drop), now),
                WsEvent::End(end) => self.firewall.inspect(Message::FrameError(*end), now),
                WsEvent::Close(echo) => {
                    out.push(CoreEvent::Write(encode_close_echo(echo)));
                    self.end(SessionEnd::PeerClosed, out);
                    continue;
                }
            };
            match verdict {
                Verdict::Registered => out.push(CoreEvent::Registered),
                Verdict::Accept(command) => {
                    let bytes = match (&command, &event) {
                        (
                            Inbound::SetImage { .. } | Inbound::SetFeedback { .. },
                            WsEvent::Text(text),
                        ) => u32::try_from(text.len()).unwrap_or(u32::MAX),
                        _ => 0,
                    };
                    out.push(CoreEvent::Accepted(command, bytes));
                }
                Verdict::Drop(_) | Verdict::Ignored => {}
                Verdict::NotProvided(id) => out.push(CoreEvent::NotProvided(id)),
                Verdict::EndSession(reason) => {
                    out.push(CoreEvent::Write(encode_host_close()));
                    let end = match reason {
                        EndReason::Registration(_) => SessionEnd::Registration,
                        EndReason::Frame(_) => SessionEnd::FrameError,
                    };
                    self.end(end, out);
                }
            }
        }
    }

    /// The pong owed for the latest ping, if any (coalesced by the decoder,
    /// so a ping flood holds one payload). The task takes it only when its
    /// writer is idle.
    pub(crate) fn take_pong(&mut self) -> Option<Vec<u8>> {
        if self.ended.is_some() {
            return None;
        }
        self.decoder
            .take_pong()
            .map(|payload| encode_pong(&payload))
    }
}

#[cfg(test)]
mod impl_tests;
