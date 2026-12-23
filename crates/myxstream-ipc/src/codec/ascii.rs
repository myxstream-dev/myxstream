//! The ASCII form of a frame, for a connection that asked for it.
//!
//! A reader that decodes each socket read on its own cannot join a character
//! cut between two reads. In an ASCII frame no character can be cut.

use std::borrow::Cow;

use super::encode::{EncodeError, EncodedReply, ReplyFault, encode_error};
use super::envelope::RequestId;
use crate::error::RpcError;
use crate::limits::FrameLimit;

/// The most bytes one byte of a frame becomes in its ASCII form: a character
/// of two bytes is written as one six-byte escape, and one of four bytes as
/// two. A character of three bytes only doubles.
pub(crate) const ASCII_GROWTH: usize = 3;

/// `frame` with every character above U+007F written as a `\uXXXX` escape in
/// lower-case digits, and one above U+FFFF as its UTF-16 surrogate pair. An
/// ASCII frame is returned as it is, without a copy.
///
/// JSON has such characters only inside strings, so the result encodes the
/// same value. Bytes that are not UTF-8, which no encoded frame has, are kept
/// unchanged.
#[must_use]
pub(crate) fn ascii_frame(frame: &[u8]) -> Cow<'_, [u8]> {
    if frame.is_ascii() {
        return Cow::Borrowed(frame);
    }
    let mut out = Vec::with_capacity(frame.len().saturating_mul(2));
    for chunk in frame.utf8_chunks() {
        for run in chunk
            .valid()
            .split_inclusive(|character: char| !character.is_ascii())
        {
            // Only the last character of a run can be outside ASCII.
            let last = run.chars().next_back().filter(|last| !last.is_ascii());
            let plain = last.map_or(run, |last| run.strip_suffix(last).unwrap_or_default());
            out.extend_from_slice(plain.as_bytes());
            if let Some(last) = last {
                for unit in last.encode_utf16(&mut [0; 2]) {
                    push_escape(&mut out, *unit);
                }
            }
        }
        out.extend_from_slice(chunk.invalid());
    }
    Cow::Owned(out)
}

fn push_escape(out: &mut Vec<u8>, unit: u16) {
    out.extend_from_slice(b"\\u");
    for shift in [12, 8, 4, 0] {
        let digit = char::from_digit(u32::from((unit >> shift) & 0xf), 16);
        // A four-bit value is always a hexadecimal digit.
        out.push(
            digit
                .and_then(|digit| u8::try_from(digit).ok())
                .unwrap_or(b'0'),
        );
    }
}

/// `reply` in its ASCII form. One that no longer fits `limit` is replaced as
/// [`encode_reply`](super::encode_reply) replaces a reply that is too large.
///
/// # Errors
///
/// As [`encode_error`], for the replacement.
pub(crate) fn ascii_reply(
    mut reply: EncodedReply,
    id: Option<&RequestId>,
    limit: FrameLimit,
) -> Result<EncodedReply, EncodeError> {
    if let Cow::Owned(frame) = ascii_frame(&reply.frame) {
        reply.frame = frame;
    }
    let length = reply.frame.len();
    if length <= limit.get() {
        return Ok(reply);
    }
    let error = RpcError::reply_too_large(limit);
    Ok(EncodedReply {
        frame: encode_error(id, &error, limit)?,
        fault: Some(ReplyFault::Oversize { length }),
        error: Some(error),
    })
}

#[cfg(test)]
mod tests;
