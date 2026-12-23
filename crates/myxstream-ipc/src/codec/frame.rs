//! Incremental NDJSON frame splitter.
//!
//! The splitter does no I/O: the caller feeds it the bytes it read and acts
//! on the events. It never holds more bytes than the limit it was built with:
//! `maxRequestBytes` for a server reading requests
//! ([`FrameSplitter::requests`]), `maxFrameBytes` for a client reading
//! replies and notifications ([`FrameSplitter::replies`]).

use crate::limits::{Channel, FrameLimit};

/// What the splitter found in the bytes fed so far.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SplitEvent {
    /// One complete frame, without its `\n`. Empty and whitespace-only frames
    /// are yielded too: admission answers them `-32700` and the connection
    /// stays open.
    Frame(Vec<u8>),
    /// `limit` bytes arrived without a `\n`. The splitter discards everything
    /// after this event. A server reading requests answers `-32600
    /// limit_exceeded` with `id: null` and `data.limit`, flushes it and
    /// closes the connection; a client reading replies
    /// closes the connection as `DaemonUnavailable(WentAway)`.
    Oversize {
        /// The limit that was exceeded.
        limit: FrameLimit,
    },
}

/// The end of a stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Eof {
    /// Bytes after the last `\n`: an unterminated fragment, discarded and
    /// never executed.
    pub discarded_bytes: usize,
}

/// Splits a byte stream into `\n`-terminated frames of at most `limit`
/// bytes including the `\n`.
#[derive(Debug)]
pub struct FrameSplitter {
    limit: FrameLimit,
    buffer: Vec<u8>,
    oversized: bool,
}

impl FrameSplitter {
    /// A splitter enforcing `limit`, whichever limit the reader needs; see
    /// [`FrameSplitter::requests`] and [`FrameSplitter::replies`].
    #[must_use]
    pub const fn new(limit: FrameLimit) -> Self {
        Self {
            limit,
            buffer: Vec::new(),
            oversized: false,
        }
    }

    /// The server's reader for `channel`: frames are bounded by its
    /// `maxRequestBytes`, and an oversized one reports that limit
    /// On the symmetric helper channel both peers read with this.
    #[must_use]
    pub const fn requests(channel: Channel) -> Self {
        Self::new(channel.max_request_bytes())
    }

    /// A client's reader for `channel`: replies and notifications are
    /// bounded by its `maxFrameBytes`.
    #[must_use]
    pub const fn replies(channel: Channel) -> Self {
        Self::new(channel.max_frame_bytes())
    }

    /// Consumes bytes from the front of `input` until one event occurs or
    /// `input` is empty. Call it again while it returns `Some`; when it
    /// returns `None`, `input` is empty.
    ///
    /// ```
    /// use myxstream_ipc::codec::{FrameSplitter, SplitEvent};
    /// use myxstream_ipc::limits::FrameLimit;
    ///
    /// let mut splitter = FrameSplitter::new(FrameLimit::AUDIOD);
    /// let mut input: &[u8] = b"{}\n{\"a\"";
    /// assert_eq!(splitter.feed(&mut input), Some(SplitEvent::Frame(b"{}".to_vec())));
    /// assert_eq!(splitter.feed(&mut input), None);
    /// assert_eq!(splitter.pending_bytes(), 4);
    /// ```
    pub fn feed(&mut self, input: &mut &[u8]) -> Option<SplitEvent> {
        if self.oversized {
            *input = &[];
            return None;
        }
        while !input.is_empty() {
            // `buffer` never reaches `limit`, so there is always room.
            let room = self.limit.get().saturating_sub(self.buffer.len());
            let take = room.min(input.len());
            let (window, rest) = input.split_at_checked(take).unwrap_or((input, &[]));
            if let Some(newline) = window.iter().position(|&byte| byte == b'\n') {
                let (content, _) = window.split_at_checked(newline).unwrap_or((window, &[]));
                self.buffer.extend_from_slice(content);
                *input = input.get(newline.saturating_add(1)..).unwrap_or_default();
                return Some(SplitEvent::Frame(std::mem::take(&mut self.buffer)));
            }
            self.buffer.extend_from_slice(window);
            *input = rest;
            if self.buffer.len() >= self.limit.get() {
                self.oversized = true;
                self.buffer = Vec::new();
                *input = &[];
                return Some(SplitEvent::Oversize { limit: self.limit });
            }
        }
        None
    }

    /// Bytes of a frame that has started but not ended (the server uses the
    /// first such byte to start the 10 s incomplete-frame timer).
    #[must_use]
    pub const fn pending_bytes(&self) -> usize {
        self.buffer.len()
    }

    /// Ends the stream, discarding any unterminated fragment.
    #[must_use]
    pub fn finish(self) -> Eof {
        Eof {
            discarded_bytes: self.buffer.len(),
        }
    }
}

#[cfg(test)]
mod tests;
