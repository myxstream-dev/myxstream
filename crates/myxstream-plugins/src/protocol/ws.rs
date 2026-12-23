//! RFC 6455 server codec for one plugin connection over its pipe pair.
//!
//! Sans-I/O: the session feeds bytes in and writes the bytes this module
//! builds. The codec is wire-transparent:
//! - fragmented text messages are reassembled, bounded by the message limit;
//!   past it the rest of that message is drained, never buffered, and the
//!   message is one dropped message;
//! - a binary message is dropped and counted, never fatal;
//! - the session ends only for what a conforming server also closes on: an
//!   unmasked client frame, non-zero RSV bits, invalid UTF-8 in a text
//!   message, and a frame or message above the 64 MiB hard cap. Other frame
//!   errors (an oversized or fragmented control frame, an unknown opcode, a
//!   stray continuation, a data frame interrupting a fragmented message)
//!   drop the affected frame or message and keep the session.
//!
//! Buffering is bounded: at most one frame header, one control payload and
//! one admissible message are held ([`FrameDecoder::buffered_len`]).

use std::str;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest as _, Sha1};

use super::limits::{
    HARD_CAP_BYTES, MAX_CONTROL_PAYLOAD_BYTES, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES,
    MAX_OUTBOUND_MESSAGE_BYTES,
};

/// RFC 6455 §1.3 accept-key GUID.
const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Opcodes (RFC 6455 §5.2).
const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// The close code answering an invalid close frame (RFC 6455 §7.4.1).
const CLOSE_PROTOCOL_ERROR: u16 = 1_002;

// ---------------------------------------------------------------------------
// Opening handshake
// ---------------------------------------------------------------------------

/// Why an opening handshake is refused. A refusal ends the session before
/// registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum HandshakeError {
    /// More than 16 KiB without the terminating blank line.
    #[error("handshake size limit")]
    TooLarge,
    /// Not ASCII.
    #[error("handshake is not ASCII")]
    NotAscii,
    /// The request line is not exactly `GET / HTTP/1.1`.
    #[error("invalid request line")]
    RequestLine,
    /// A malformed header line.
    #[error("invalid header")]
    Header,
    /// A header repeated.
    #[error("duplicate header")]
    DuplicateHeader,
    /// No `Host`.
    #[error("host required")]
    Host,
    /// No `Upgrade: websocket`.
    #[error("upgrade required")]
    Upgrade,
    /// `Connection` lacks the `upgrade` token.
    #[error("connection upgrade required")]
    Connection,
    /// `Sec-WebSocket-Version` is not 13.
    #[error("unsupported version")]
    Version,
    /// A subprotocol was requested.
    #[error("subprotocol negotiation unsupported")]
    Subprotocol,
    /// The key is absent or does not decode to 16 bytes.
    #[error("invalid key")]
    Key,
}

/// An accepted opening handshake.
#[derive(Debug)]
pub(crate) struct Handshake {
    /// The `101 Switching Protocols` response to write.
    pub(crate) response: Vec<u8>,
    /// Bytes received after the request: the first frame data.
    pub(crate) remaining: Vec<u8>,
}

/// Incremental reader of the opening handshake. Each push scans only the
/// new bytes (plus three for a terminator split across reads), so reading
/// the request costs linear work whatever the read sizes; the buffer never
/// exceeds 16 KiB plus one read.
#[derive(Debug, Default)]
pub(crate) struct HandshakeReader {
    buffer: Vec<u8>,
    scanned: usize,
}

impl HandshakeReader {
    /// Adds received bytes. `Ok(None)` asks for more.
    ///
    /// # Errors
    ///
    /// Returns why the request is refused.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Option<Handshake>, HandshakeError> {
        self.buffer.extend_from_slice(bytes);
        let start = self.scanned.saturating_sub(3);
        let found = self
            .buffer
            .get(start..)
            .and_then(find_blank_line)
            .and_then(|offset| start.checked_add(offset));
        let Some(boundary) = found else {
            self.scanned = self.buffer.len();
            return if self.buffer.len() > MAX_HANDSHAKE_BYTES {
                Err(HandshakeError::TooLarge)
            } else {
                Ok(None)
            };
        };
        let consumed = boundary.checked_add(4).ok_or(HandshakeError::TooLarge)?;
        if consumed > MAX_HANDSHAKE_BYTES {
            return Err(HandshakeError::TooLarge);
        }
        let head = self
            .buffer
            .get(..boundary)
            .ok_or(HandshakeError::TooLarge)?;
        let response = handshake_response(head)?;
        let remaining = self.buffer.get(consumed..).unwrap_or_default().to_vec();
        self.buffer = Vec::new();
        self.scanned = 0;
        Ok(Some(Handshake {
            response,
            remaining,
        }))
    }
}

/// Validates the request head (without its blank line) and builds the
/// `101` response.
fn handshake_response(head: &[u8]) -> Result<Vec<u8>, HandshakeError> {
    if !head.is_ascii() {
        return Err(HandshakeError::NotAscii);
    }
    let head = str::from_utf8(head).map_err(|_| HandshakeError::NotAscii)?;
    let mut lines = head.split("\r\n");
    if lines.next() != Some("GET / HTTP/1.1") {
        return Err(HandshakeError::RequestLine);
    }
    let mut headers: Vec<(String, &str)> = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(HandshakeError::Header)?;
        if !is_http_token(name) {
            return Err(HandshakeError::Header);
        }
        let value = value.trim_matches(|character| character == ' ' || character == '\t');
        if value
            .chars()
            .any(|character| character < ' ' && character != '\t')
        {
            return Err(HandshakeError::Header);
        }
        let name = name.to_ascii_lowercase();
        if headers.iter().any(|(seen, _)| *seen == name) {
            return Err(HandshakeError::DuplicateHeader);
        }
        headers.push((name, value));
    }
    let header = |name: &str| {
        headers
            .iter()
            .find_map(|(seen, value)| (seen == name).then_some(*value))
    };
    if header("host").is_none_or(str::is_empty) {
        return Err(HandshakeError::Host);
    }
    if !header("upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket")) {
        return Err(HandshakeError::Upgrade);
    }
    let connection_upgrade = header("connection").is_some_and(|value| {
        value
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
    });
    if !connection_upgrade {
        return Err(HandshakeError::Connection);
    }
    if header("sec-websocket-version") != Some("13") {
        return Err(HandshakeError::Version);
    }
    // Extensions are declined by omitting the response header; RSV bits
    // then stay forbidden. A subprotocol changes message semantics.
    if header("sec-websocket-protocol").is_some() {
        return Err(HandshakeError::Subprotocol);
    }
    let key = header("sec-websocket-key").ok_or(HandshakeError::Key)?;
    let decoded = STANDARD.decode(key).map_err(|_| HandshakeError::Key)?;
    if decoded.len() != 16 {
        return Err(HandshakeError::Key);
    }
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WEBSOCKET_GUID);
    let accept = STANDARD.encode(hasher.finalize());
    let mut response = Vec::with_capacity(160);
    response.extend_from_slice(
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ",
    );
    response.extend_from_slice(accept.as_bytes());
    response.extend_from_slice(b"\r\n\r\n");
    Ok(response)
}

fn find_blank_line(input: &[u8]) -> Option<usize> {
    input.windows(4).position(|window| window == b"\r\n\r\n")
}

/// RFC 7230 `token`.
fn is_http_token(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

// ---------------------------------------------------------------------------
// Frame decoding
// ---------------------------------------------------------------------------

/// A frame or message dropped without ending the session.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum WsDrop {
    /// A binary message, counted as a drop by the session.
    BinaryMessage,
    /// A text message above [`MAX_MESSAGE_BYTES`], drained unbuffered.
    OversizeMessage,
    /// A control frame above 125 bytes.
    ControlTooLong,
    /// A control frame without FIN.
    FragmentedControl,
    /// A reserved opcode.
    UnknownOpcode,
    /// A continuation frame with no message in progress.
    UnexpectedContinuation,
    /// A fragmented message interrupted by a new data frame; the interrupted
    /// message is dropped and the new one decoded.
    InterruptedMessage,
}

/// A frame error that ends the session (only what a conforming
/// server also closes on).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WsEnd {
    /// A client frame without the mask bit.
    UnmaskedFrame,
    /// Non-zero RSV bits (no extension is negotiated).
    ReservedBits,
    /// A text message that is not UTF-8.
    InvalidUtf8,
    /// A frame or message above the 64 MiB hard cap.
    HardCap,
}

/// One decoder outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WsEvent {
    /// A complete text message.
    Text(String),
    /// A dropped frame or message (counted by the session).
    Dropped(WsDrop),
    /// The peer closed: write [`encode_close_echo`] of this payload and end.
    Close(Vec<u8>),
    /// A fatal frame error: end the session.
    End(WsEnd),
}

/// Where the current frame's payload goes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sink {
    /// Appended to the message in progress (or drained if it is oversize).
    Message,
    /// Collected as a control payload (≤ 125 bytes).
    Control(u8),
    /// Discarded (a dropped frame).
    Discard,
}

#[derive(Clone, Copy, Debug)]
struct FrameState {
    fin: bool,
    mask: [u8; 4],
    /// Payload bytes still to come.
    remaining: u64,
    /// Payload bytes seen so far (mask phase).
    offset: u64,
    sink: Sink,
}

#[derive(Debug)]
struct MessageState {
    text: bool,
    /// Held only while the message is text and within the limit.
    buffer: Vec<u8>,
    total: u64,
    oversize: bool,
    utf8: Utf8Stream,
}

/// Streaming client-frame decoder.
#[derive(Debug, Default)]
pub(crate) struct FrameDecoder {
    header: Vec<u8>,
    frame: Option<FrameState>,
    message: Option<MessageState>,
    control: Vec<u8>,
    /// The pong owed for the most recent ping. Pongs are coalesced (RFC 6455
    /// §5.5.3: answering only the latest ping is allowed), so a ping flood
    /// holds at most one 125-byte payload and is never rate-limited beyond
    /// that.
    pending_pong: Option<Vec<u8>>,
    waiting_for_registration: bool,
    finished: bool,
}

impl FrameDecoder {
    /// A decoder for a freshly accepted connection.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A loopback socket waiting for its first text registration.
    pub(crate) fn registration() -> Self {
        Self {
            waiting_for_registration: true,
            ..Self::new()
        }
    }

    /// Bytes currently held: one partial header, one control payload, one
    /// pending pong and at most one admissible message
    /// (≤ [`MAX_MESSAGE_BYTES`]).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "exposed for bounded transport proofs")
    )]
    pub(crate) fn buffered_len(&self) -> usize {
        self.header
            .len()
            .saturating_add(self.control.len())
            .saturating_add(self.pending_pong.as_ref().map_or(0, Vec::len))
            .saturating_add(
                self.message
                    .as_ref()
                    .map_or(0, |message| message.buffer.len()),
            )
    }

    /// The pong to write, if a ping arrived since the last call: answer with
    /// [`encode_pong`]. The session calls this when its writer is free; any
    /// pings in between are coalesced into the latest.
    pub(crate) fn take_pong(&mut self) -> Option<Vec<u8>> {
        self.pending_pong.take()
    }

    /// Whether a close or a fatal error was decoded; later input is ignored.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "exposed for transport state proofs")
    )]
    pub(crate) const fn is_finished(&self) -> bool {
        self.finished
    }

    /// Decodes `input`, appending outcomes to `out`.
    pub(crate) fn decode(&mut self, mut input: &[u8], out: &mut Vec<WsEvent>) {
        while !input.is_empty() && !self.finished {
            match self.frame {
                None => input = self.read_header(input, out),
                Some(frame) => input = self.read_payload(frame, input, out),
            }
        }
    }

    fn finish(&mut self, event: WsEvent, out: &mut Vec<WsEvent>) {
        self.finished = true;
        self.header.clear();
        self.control.clear();
        self.message = None;
        self.frame = None;
        self.pending_pong = None;
        out.push(event);
    }

    /// Consumes header bytes; starts a frame once the header is complete.
    fn read_header<'a>(&mut self, input: &'a [u8], out: &mut Vec<WsEvent>) -> &'a [u8] {
        let mut input = input;
        // First the two fixed bytes, so mask and RSV fail fast.
        while self.header.len() < 2 {
            let Some((&byte, tail)) = input.split_first() else {
                return input;
            };
            if self.waiting_for_registration && self.header.is_empty() && byte & 0x0f == OP_BINARY {
                self.finish(WsEvent::Dropped(WsDrop::BinaryMessage), out);
                return &[];
            }
            self.header.push(byte);
            input = tail;
        }
        let (first, second) = match self.header.as_slice() {
            [first, second, ..] => (*first, *second),
            _ => return input,
        };
        if first & 0x70 != 0 {
            self.finish(WsEvent::End(WsEnd::ReservedBits), out);
            return &[];
        }
        if second & 0x80 == 0 {
            self.finish(WsEvent::End(WsEnd::UnmaskedFrame), out);
            return &[];
        }
        let extended = match second & 0x7F {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let needed = 2_usize.saturating_add(extended).saturating_add(4);
        let missing = needed.saturating_sub(self.header.len());
        let take = missing.min(input.len());
        let (head, tail) = input.split_at(take);
        self.header.extend_from_slice(head);
        if self.header.len() < needed {
            return tail;
        }
        let extension = self.header.get(2..2_usize.saturating_add(extended));
        let length = match (second & 0x7F, extension) {
            (126, Some(&[high, low])) => u64::from(u16::from_be_bytes([high, low])),
            (127, Some(bytes)) => <[u8; 8]>::try_from(bytes).map_or(u64::MAX, u64::from_be_bytes),
            (short, _) => u64::from(short),
        };
        let mut mask = [0_u8; 4];
        if let Some(bytes) = self.header.get(needed.saturating_sub(4)..needed) {
            mask.copy_from_slice(bytes);
        }
        self.header.clear();
        if length > HARD_CAP_BYTES {
            // Includes a 64-bit length with its most significant bit set.
            self.finish(WsEvent::End(WsEnd::HardCap), out);
            return &[];
        }
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0F;
        let sink = self.begin_frame(fin, opcode, length, out);
        if self.finished {
            return &[];
        }
        let frame = FrameState {
            fin,
            mask,
            remaining: length,
            offset: 0,
            sink,
        };
        self.frame = Some(frame);
        if length == 0 {
            self.complete_frame(frame, out);
        }
        tail
    }

    /// Classifies a frame from its header and prepares its sink.
    fn begin_frame(&mut self, fin: bool, opcode: u8, length: u64, out: &mut Vec<WsEvent>) -> Sink {
        match opcode {
            OP_CLOSE | OP_PING | OP_PONG => {
                if !fin {
                    out.push(WsEvent::Dropped(WsDrop::FragmentedControl));
                    Sink::Discard
                } else if length > MAX_CONTROL_PAYLOAD_BYTES as u64 {
                    out.push(WsEvent::Dropped(WsDrop::ControlTooLong));
                    Sink::Discard
                } else {
                    self.control.clear();
                    Sink::Control(opcode)
                }
            }
            OP_TEXT | OP_BINARY => {
                if self.message.take().is_some() {
                    out.push(WsEvent::Dropped(WsDrop::InterruptedMessage));
                }
                self.message = Some(MessageState {
                    text: opcode == OP_TEXT,
                    buffer: Vec::new(),
                    total: 0,
                    oversize: false,
                    utf8: Utf8Stream::default(),
                });
                self.grow_message(length, out);
                Sink::Message
            }
            OP_CONTINUATION => {
                if self.message.is_some() {
                    self.grow_message(length, out);
                    Sink::Message
                } else {
                    out.push(WsEvent::Dropped(WsDrop::UnexpectedContinuation));
                    Sink::Discard
                }
            }
            _ => {
                out.push(WsEvent::Dropped(WsDrop::UnknownOpcode));
                Sink::Discard
            }
        }
    }

    /// Accounts a data frame's declared length to the message in progress.
    fn grow_message(&mut self, length: u64, out: &mut Vec<WsEvent>) {
        let Some(message) = self.message.as_mut() else {
            return;
        };
        message.total = message.total.saturating_add(length);
        if message.total > HARD_CAP_BYTES {
            self.finish(WsEvent::End(WsEnd::HardCap), out);
            return;
        }
        if !message.text || message.total > MAX_MESSAGE_BYTES as u64 {
            // Binary messages and oversize text are drained, never held.
            message.oversize = message.text;
            message.buffer = Vec::new();
        } else if let Ok(total) = usize::try_from(message.total) {
            message
                .buffer
                .reserve(total.saturating_sub(message.buffer.len()));
        }
    }

    fn read_payload<'a>(
        &mut self,
        mut frame: FrameState,
        input: &'a [u8],
        out: &mut Vec<WsEvent>,
    ) -> &'a [u8] {
        let available = u64::try_from(input.len()).unwrap_or(u64::MAX);
        let take = usize::try_from(frame.remaining.min(available)).unwrap_or(input.len());
        let (chunk, tail) = input.split_at(take.min(input.len()));
        let phase = usize::try_from(frame.offset & 3).unwrap_or(0);
        let mask = frame.mask;
        let unmasked = chunk
            .iter()
            .zip(mask.iter().cycle().skip(phase))
            .map(|(byte, key)| byte ^ key);
        match frame.sink {
            Sink::Discard => {}
            Sink::Control(_) => self.control.extend(unmasked),
            Sink::Message => {
                if let Some(message) = self.message.as_mut()
                    && message.text
                {
                    let start = message.buffer.len();
                    if message.oversize {
                        // Drained through a fixed block: never held.
                        let mut block = [0_u8; 1_024];
                        let mut unmasked = unmasked.peekable();
                        while unmasked.peek().is_some() {
                            let mut filled = 0_usize;
                            for (slot, byte) in block.iter_mut().zip(unmasked.by_ref()) {
                                *slot = byte;
                                filled = filled.saturating_add(1);
                            }
                            let valid = block
                                .get(..filled)
                                .is_some_and(|bytes| message.utf8.feed(bytes));
                            if !valid {
                                self.finish(WsEvent::End(WsEnd::InvalidUtf8), out);
                                return &[];
                            }
                        }
                    } else {
                        message.buffer.extend_from_slice(chunk);
                        let fresh = message.buffer.get_mut(start..).unwrap_or_default();
                        let mut mask = mask;
                        mask.rotate_left(phase);
                        let mask_word = u32::from_ne_bytes(mask);
                        let (words, remainder) = fresh.as_chunks_mut::<4>();
                        for word in words {
                            *word = (u32::from_ne_bytes(*word) ^ mask_word).to_ne_bytes();
                        }
                        for (byte, key) in remainder.iter_mut().zip(mask) {
                            *byte ^= key;
                        }
                        if !message.utf8.feed(fresh) {
                            self.finish(WsEvent::End(WsEnd::InvalidUtf8), out);
                            return &[];
                        }
                    }
                }
            }
        }
        let consumed = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        frame.remaining = frame.remaining.saturating_sub(consumed);
        frame.offset = frame.offset.wrapping_add(consumed);
        self.frame = Some(frame);
        if frame.remaining == 0 {
            self.complete_frame(frame, out);
        }
        tail
    }

    fn complete_frame(&mut self, frame: FrameState, out: &mut Vec<WsEvent>) {
        self.frame = None;
        match frame.sink {
            Sink::Discard => {}
            Sink::Control(opcode) => {
                let payload = std::mem::take(&mut self.control);
                match opcode {
                    OP_PING => self.pending_pong = Some(payload),
                    OP_CLOSE => {
                        let echo = close_echo(&payload);
                        self.finish(WsEvent::Close(echo), out);
                    }
                    // A pong is ignored.
                    _ => {}
                }
            }
            Sink::Message => {
                if !frame.fin {
                    return;
                }
                let Some(message) = self.message.take() else {
                    return;
                };
                if !message.text {
                    out.push(WsEvent::Dropped(WsDrop::BinaryMessage));
                } else if !message.utf8.is_complete() {
                    self.finish(WsEvent::End(WsEnd::InvalidUtf8), out);
                } else if message.oversize {
                    out.push(WsEvent::Dropped(WsDrop::OversizeMessage));
                } else {
                    match String::from_utf8(message.buffer) {
                        Ok(text) => {
                            self.waiting_for_registration = false;
                            out.push(WsEvent::Text(text));
                        }
                        Err(_) => self.finish(WsEvent::End(WsEnd::InvalidUtf8), out),
                    }
                }
            }
        }
    }
}

/// The payload the host echoes for a received close frame: the same status
/// code (without the reason) when it is valid, else 1002 (RFC 6455 §5.5.1,
/// §7.4).
fn close_echo(payload: &[u8]) -> Vec<u8> {
    match payload {
        [] => Vec::new(),
        [high, low, reason @ ..] => {
            let code = u16::from_be_bytes([*high, *low]);
            let valid_code = matches!(code, 1_000..=1_003 | 1_007..=1_014 | 3_000..=4_999);
            if valid_code && str::from_utf8(reason).is_ok() {
                code.to_be_bytes().to_vec()
            } else {
                CLOSE_PROTOCOL_ERROR.to_be_bytes().to_vec()
            }
        }
        [_] => CLOSE_PROTOCOL_ERROR.to_be_bytes().to_vec(),
    }
}

/// Incremental UTF-8 validation across frame and chunk boundaries.
#[derive(Clone, Copy, Debug, Default)]
struct Utf8Stream {
    pending: [u8; 4],
    pending_len: usize,
}

impl Utf8Stream {
    /// Feeds bytes; `false` once the stream cannot be UTF-8.
    fn feed(&mut self, mut bytes: &[u8]) -> bool {
        if self.pending_len > 0 {
            let Some(&lead) = self.pending.first() else {
                return false;
            };
            let width: usize = match lead {
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => return false,
            };
            let missing = width.saturating_sub(self.pending_len);
            let take = missing.min(bytes.len());
            let (head, tail) = bytes.split_at(take);
            for &byte in head {
                if let Some(slot) = self.pending.get_mut(self.pending_len) {
                    *slot = byte;
                }
                self.pending_len = self.pending_len.saturating_add(1);
            }
            bytes = tail;
            let Some(sequence) = self.pending.get(..self.pending_len) else {
                return false;
            };
            if self.pending_len < width {
                // Still incomplete: it must at least be a valid prefix.
                return matches!(str::from_utf8(sequence), Err(error) if error.error_len().is_none());
            }
            if str::from_utf8(sequence).is_err() {
                return false;
            }
            self.pending_len = 0;
        }
        match str::from_utf8(bytes) {
            Ok(_) => true,
            Err(error) if error.error_len().is_none() => {
                let tail = bytes.get(error.valid_up_to()..).unwrap_or_default();
                if tail.len() > 3 {
                    return false;
                }
                for (slot, &byte) in self.pending.iter_mut().zip(tail) {
                    *slot = byte;
                }
                self.pending_len = tail.len();
                true
            }
            Err(_) => false,
        }
    }

    /// Whether the stream ends on a character boundary.
    const fn is_complete(&self) -> bool {
        self.pending_len == 0
    }
}

// ---------------------------------------------------------------------------
// Server frames
// ---------------------------------------------------------------------------

/// An outbound message above [`MAX_OUTBOUND_MESSAGE_BYTES`]: a failed send,
/// dropped and counted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("outbound message of {length} bytes exceeds the limit")]
pub(crate) struct OutboundTooLarge {
    /// The message length in bytes.
    pub(crate) length: usize,
}

/// One unmasked, final server text frame.
///
/// # Errors
///
/// Returns [`OutboundTooLarge`] above the outbound limit.
pub(crate) fn encode_text(text: &str) -> Result<Vec<u8>, OutboundTooLarge> {
    if text.len() > MAX_OUTBOUND_MESSAGE_BYTES {
        return Err(OutboundTooLarge { length: text.len() });
    }
    Ok(encode_frame(OP_TEXT, text.as_bytes()))
}

/// The pong answering a ping's payload (≤ 125 bytes by construction).
pub(crate) fn encode_pong(payload: &[u8]) -> Vec<u8> {
    let payload = payload.get(..MAX_CONTROL_PAYLOAD_BYTES).unwrap_or(payload);
    encode_frame(OP_PONG, payload)
}

/// The close frame echoing a received close ([`WsEvent::Close`]).
pub(crate) fn encode_close_echo(echo: &[u8]) -> Vec<u8> {
    let echo = echo.get(..2).unwrap_or(echo);
    encode_frame(OP_CLOSE, echo)
}

/// The close frame the host sends when it ends a session (code 1000).
pub(crate) fn encode_host_close() -> Vec<u8> {
    encode_frame(OP_CLOSE, &super::limits::HOST_CLOSE_CODE.to_be_bytes())
}

fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let length = payload.len();
    let mut frame = Vec::with_capacity(length.saturating_add(10));
    frame.push(0x80 | opcode);
    if length < 126 {
        frame.push(u8::try_from(length).unwrap_or(0));
    } else if let Ok(short) = u16::try_from(length) {
        frame.push(126);
        frame.extend_from_slice(&short.to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&u64::try_from(length).unwrap_or(u64::MAX).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    frame
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::accept_handshake;
