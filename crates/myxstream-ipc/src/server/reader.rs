//! Inbound buffering for one connection, including the inbound parse
//! memory bound.
//!
//! [`FrameReader`] is synchronous: the connection task asks it what to do
//! next ([`FrameReader::step`]) and feeds it the bytes it read. It enforces
//! the large-parse rule by construction: without the permit, the bytes of
//! the current frame plus the bytes read past it never exceed
//! [`FREE_PARSE_BYTES`]; it asks for the permit before the frame would grow
//! past that, and reads nothing while it waits.

use std::io;

use crate::codec::{FrameSplitter, SplitEvent};
use crate::limits::{FREE_PARSE_BYTES, FrameLimit};

/// What the connection task does next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    /// A complete request frame, without its `\n`.
    Frame(Vec<u8>),
    /// `maxRequestBytes` arrived without a `\n`.
    Oversize(FrameLimit),
    /// The frame is about to exceed 16 KiB: acquire the large-parse permit,
    /// then call [`FrameReader::grant_permit`].
    NeedPermit,
    /// Read at most this many bytes (always ≥ 1) and [`FrameReader::push`]
    /// them.
    Read(usize),
}

/// The inbound state of one connection.
#[derive(Debug)]
pub(crate) struct FrameReader {
    splitter: FrameSplitter,
    /// Bytes read but not yet fed to the splitter: the rest of a read that
    /// completed an earlier frame.
    input: Vec<u8>,
    limit: FrameLimit,
    chunk: usize,
    permit: bool,
}

impl FrameReader {
    /// A reader enforcing `limit` (`maxRequestBytes`), reading at most
    /// `chunk` bytes at a time while it holds the permit.
    pub(crate) fn new(limit: FrameLimit, chunk: usize) -> Self {
        Self {
            splitter: FrameSplitter::new(limit),
            input: Vec::new(),
            limit,
            chunk: chunk.clamp(1, FREE_PARSE_BYTES),
            permit: false,
        }
    }

    /// Whether any byte of a next frame is already buffered.
    pub(crate) fn has_buffered(&self) -> bool {
        !self.input.is_empty() || self.splitter.pending_bytes() > 0
    }

    /// The next action. Feeds buffered input to the splitter first.
    pub(crate) fn step(&mut self) -> Step {
        let mut slice = self.input.as_slice();
        let event = self.splitter.feed(&mut slice);
        let consumed = self.input.len().saturating_sub(slice.len());
        self.input.drain(..consumed);
        if self.input.is_empty() {
            // Release the read capacity: an idle connection holds no raw
            // bytes beyond its splitter's pending frame.
            self.input = Vec::new();
        }
        match event {
            Some(SplitEvent::Frame(frame)) => {
                // The permit, if any, belongs to this frame; the task keeps
                // the semaphore permit until the frame's parse tree is gone.
                self.permit = false;
                return Step::Frame(frame);
            }
            Some(SplitEvent::Oversize { limit }) => {
                self.permit = false;
                self.input.clear();
                return Step::Oversize(limit);
            }
            None => {}
        }
        // `feed` returned no event, so it consumed every buffered byte.
        let pending = self.splitter.pending_bytes();
        if self.permit {
            let room = self.limit.get().saturating_sub(pending);
            Step::Read(room.min(self.chunk).max(1))
        } else if pending >= FREE_PARSE_BYTES {
            Step::NeedPermit
        } else {
            Step::Read(FREE_PARSE_BYTES.saturating_sub(pending))
        }
    }

    /// Records that the task now holds the large-parse permit.
    pub(crate) fn grant_permit(&mut self) {
        self.permit = true;
    }

    /// Reads at most `capacity` bytes (the last [`Step::Read`]) with `read`
    /// directly into the reader's own buffer, so no other buffer holds raw
    /// bytes. Returns what `read` returned; `Ok(0)` is EOF.
    pub(crate) fn read_with(
        &mut self,
        capacity: usize,
        read: impl FnOnce(&mut [u8]) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let start = self.input.len();
        self.input.resize(start.saturating_add(capacity), 0);
        let outcome = read(self.input.get_mut(start..).unwrap_or_default());
        let kept = match &outcome {
            Ok(read) => start.saturating_add(*read).min(self.input.len()),
            Err(_) => start,
        };
        self.input.truncate(kept);
        outcome
    }
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "test fixtures index their own in-bounds byte streams"
)]
mod tests;

#[cfg(test)]
mod impl_tests;
