//! Transport-agnostic, synchronous wire codec.
//!
//! Inbound: [`FrameSplitter`] turns bytes into frames; [`admit`] applies
//! the request admission checks to a request frame; [`Request::params`]
//! decodes its params.
//! Clients parse replies and notifications with [`parse_inbound`].
//! Outbound: [`encode_reply`], [`encode_error`], [`encode_notification`] and
//! [`encode_request`] write compact frames and enforce the frame limits.
//!
//! The codec serves the client, the server and standalone wire consumers.
//!
//! Opaque JSON (`JsonObject`) in DTOs is built on this codec's own
//! value tree, never on `serde_json::Value`: with the workspace's
//! `arbitrary_precision` feature, `serde_json` numbers cross a serializer as
//! private-token structs, which this codec refuses in both directions.
//!
//! Hand-off to the DTO units, met by [`crate::types::JsonObject`]: it
//! refuses a member name starting with `$serde_json::private::` wherever it
//! is admitted (wire decode, any other deserializer, construction). The
//! codec refuses it as a struct name, a newtype name and an object key, on
//! encode and decode alike.
//!
//! Error types: [`ParseError`], [`DecodeError`], [`EncodeError`],
//! [`InboundError`] and [`Rejection`] are deliberately separate. Each
//! boundary has its own error enum, and these are distinct
//! boundaries (strict parse, DTO decode, encode, client receive, server
//! admission) whose callers handle different outcomes.

#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

mod ascii;
mod de;
mod encode;
mod envelope;
mod frame;
mod json;
mod pointer;

pub(crate) use ascii::{ASCII_GROWTH, ascii_frame, ascii_reply};
pub use de::{DecodeError, decode};
pub(crate) use de::{reject, reject_item};
pub use encode::{
    EncodeError, EncodedReply, ReplyFault, encode_compact, encode_error, encode_notification,
    encode_pretty, encode_reply, encode_request, encoded_len, to_vec,
};
pub(crate) use encode::{SERDE_JSON_NUMBER, SERDE_JSON_PRIVATE, to_vec_admitting_serde_numbers};
pub use envelope::{
    Inbound, InboundError, MethodName, NoParams, Payload, PeerInbound, PeerRefusal, Rejection,
    Request, RequestId, admit, admit_peer, parse_inbound,
};
pub use frame::{Eof, FrameSplitter, SplitEvent};
pub use json::{Number, PARSE_BYTES_PER_INPUT_BYTE, ParseError, Value, parse};
pub use pointer::JsonPointer;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::{test_decode, test_encode};
