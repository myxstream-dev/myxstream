//! Compact UTF-8 JSON encoder and frame builders.
//!
//! The serializer is our own so the wire rules hold for every value, not just
//! for values built from validated types: finite numbers only, every integer
//! within `±(2^53 − 1)`, string member names, nesting ≤ 128. Strings and
//! finite floats are formatted by `serde_json` (mandatory escapes only; the
//! shortest round-trip float form).

use std::fmt::Display;
use std::{io, mem};

use myxstream_core::toml_doc::json_string_size;
use serde::ser::{self, Serialize, Serializer};

use super::envelope::{MethodName, RequestId};
use crate::error::RpcError;
use crate::limits::{FrameLimit, MAX_NESTING, MAX_SAFE_INTEGER};

/// Why a value cannot be encoded as a wire frame. A daemon reply that hits
/// one of these is answered `-32603 internal`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EncodeError {
    /// A `NaN` or infinite float.
    #[error("non-finite number")]
    NonFiniteNumber,
    /// An integer outside `±(2^53 − 1)`.
    #[error("integer outside ±(2^53−1)")]
    IntegerOutOfRange,
    /// A map key that does not encode as a JSON string.
    #[error("map key is not a string")]
    NonStringKey,
    /// Containers nested deeper than 128.
    #[error("nesting deeper than 128")]
    TooDeep,
    /// A `result` or `params` that is not a JSON object.
    #[error("payload is not a JSON object")]
    NotAnObject,
    /// The frame, including its `\n`, exceeds its limit.
    #[error("frame of {length} bytes exceeds the {limit}-byte limit")]
    TooLarge {
        /// Encoded length including the `\n`.
        length: usize,
        /// The limit it exceeds.
        limit: usize,
    },
    /// A `serde_json` private token (`arbitrary_precision` numbers,
    /// `RawValue`): its content would bypass the number and string rules.
    #[error("serde_json private token in a wire value")]
    PrivateToken,
    /// A `Serialize` implementation reported an error.
    #[error("value refused to serialize: {0}")]
    Custom(String),
}

impl ser::Error for EncodeError {
    fn custom<T: Display>(message: T) -> Self {
        Self::Custom(message.to_string())
    }
}

/// Encodes `value` as compact JSON under the wire rules,
/// without a trailing `\n`.
///
/// # Errors
///
/// Returns why the value cannot be encoded (a non-finite number, an unsafe
/// integer, nesting deeper than 128, a `serde_json` private token, …).
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut writer = JsonWriter::new(Vec::new(), false);
    value.serialize(&mut writer)?;
    Ok(writer.out)
}

/// The length of [`to_vec`]'s output for `value`, measured without building
/// it. The checking serializer runs over a counting sink. The count equals
/// the number of bytes [`to_vec`] would return, with the same refusal errors.
///
/// # Errors
///
/// As [`to_vec`].
pub fn encoded_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, EncodeError> {
    let mut writer = JsonWriter::new(Counter::default(), false);
    value.serialize(&mut writer)?;
    Ok(writer.out.len)
}

/// As [`to_vec`], but also admits `serde_json`'s `arbitrary_precision`
/// number token (how a `serde_json::Number` serializes in this workspace).
/// Its literal must pass the codec's own number grammar and the wire rules
/// (finite, integers within `±(2^53 − 1)`) and is written in the codec's
/// form. Every other private token is still refused. Never used for frames:
/// only `JsonObject::from_serialize` builds opaque JSON with it.
pub(crate) fn to_vec_admitting_serde_numbers<T: Serialize + ?Sized>(
    value: &T,
) -> Result<Vec<u8>, EncodeError> {
    let mut writer = JsonWriter::new(Vec::new(), true);
    value.serialize(&mut writer)?;
    Ok(writer.out)
}

/// Encodes `value` as one compact JSON text under the wire rules
/// what a frame would carry for it, without framing. The CLI
/// writes daemon error `data` members with it.
///
/// # Errors
///
/// Returns why the value cannot be encoded (a non-finite number, an unsafe
/// integer, nesting deeper than 128, …).
pub fn encode_compact<T: Serialize + ?Sized>(value: &T) -> Result<String, EncodeError> {
    let bytes = to_vec(value)?;
    String::from_utf8(bytes).map_err(|_| EncodeError::Custom(String::from("invalid UTF-8")))
}

/// Encodes `value` in the product's pretty-printed form: the compact encoding of [`encode_compact`] laid out
/// with a two-space indent, every array element and object member on its own
/// line, `": "` between a member name and its value, and `[]`/`{}` for empty
/// containers. Strings keep raw UTF-8 and only the mandatory escapes, numbers
/// keep their wire form (integers as integers, floats in shortest round-trip
/// form), and there is no trailing newline.
///
/// # Errors
///
/// As [`encode_compact`].
pub fn encode_pretty<T: Serialize + ?Sized>(value: &T) -> Result<String, EncodeError> {
    let compact = to_vec(value)?;
    let pretty = indent(&compact);
    String::from_utf8(pretty).map_err(|_| EncodeError::Custom(String::from("invalid UTF-8")))
}

/// Lays out compact JSON (no insignificant whitespace) with a two-space
/// indent. Only ASCII structural bytes outside strings are touched, so the
/// result stays valid UTF-8 whenever the input is.
fn indent(compact: &[u8]) -> Vec<u8> {
    fn newline(out: &mut Vec<u8>, depth: usize) {
        out.push(b'\n');
        for _ in 0..depth {
            out.extend_from_slice(b"  ");
        }
    }
    let mut out = Vec::with_capacity(compact.len().saturating_mul(2));
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut bytes = compact.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                out.push(byte);
            }
            b'{' | b'[' => {
                let close = if byte == b'{' { b'}' } else { b']' };
                out.push(byte);
                if bytes.peek() == Some(&close) {
                    out.push(close);
                    bytes.next();
                } else {
                    depth = depth.saturating_add(1);
                    newline(&mut out, depth);
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(byte);
            }
            b',' => {
                out.push(byte);
                newline(&mut out, depth);
            }
            b':' => out.extend_from_slice(b": "),
            other => out.push(other),
        }
    }
    out
}

impl JsonWriter<Vec<u8>> {
    /// Appends an object member value. Encoding failures take precedence
    /// over the shape check and discard the frame at the caller.
    fn push_object<T: Serialize + ?Sized>(&mut self, payload: &T) -> Result<(), EncodeError> {
        let start = self.out.len();
        payload.serialize(&mut *self)?;
        if self.out.get(start) != Some(&b'{') {
            return Err(EncodeError::NotAnObject);
        }
        Ok(())
    }
}

fn finish(mut out: Vec<u8>, limit: FrameLimit) -> Result<Vec<u8>, EncodeError> {
    out.extend_from_slice(b"}\n");
    if out.len() > limit.get() {
        return Err(EncodeError::TooLarge {
            length: out.len(),
            limit: limit.get(),
        });
    }
    Ok(out)
}

/// Encodes a request frame (client side) within `limit`, the daemon's
/// `maxRequestBytes` ([`crate::limits::Channel::max_request_bytes`]). An
/// oversized request is refused locally: map
/// [`EncodeError::TooLarge`] to [`RpcError::request_too_large`] with the same
/// limit.
///
/// # Errors
///
/// Returns why the request cannot be sent.
pub fn encode_request<P: Serialize + ?Sized>(
    id: &RequestId,
    method: &MethodName,
    params: Option<&P>,
    limit: FrameLimit,
) -> Result<Vec<u8>, EncodeError> {
    // Envelope punctuation is written outside the payload nesting budget.
    let mut writer = JsonWriter::new(b"{\"jsonrpc\":\"2.0\",\"id\":".to_vec(), false);
    id.serialize(&mut writer)?;
    writer.out.extend_from_slice(b",\"method\":");
    method.serialize(&mut writer)?;
    if let Some(params) = params {
        writer.out.extend_from_slice(b",\"params\":");
        writer.push_object(params)?;
    }
    finish(writer.out, limit)
}

/// Encodes a notification frame (daemon side) within `limit`: the channel
/// limit or the notification class cap. What happens to an
/// oversized notification depends on its class, so it is the
/// caller's decision.
///
/// # Errors
///
/// Returns why the notification cannot be sent.
pub fn encode_notification<P: Serialize + ?Sized>(
    method: &MethodName,
    params: &P,
    limit: FrameLimit,
) -> Result<Vec<u8>, EncodeError> {
    let mut writer = JsonWriter::new(b"{\"jsonrpc\":\"2.0\",\"method\":".to_vec(), false);
    method.serialize(&mut writer)?;
    writer.out.extend_from_slice(b",\"params\":");
    writer.push_object(params)?;
    finish(writer.out, limit)
}

/// Encodes an error reply. `id: None` writes `id: null`.
///
/// # Errors
///
/// Returns why the frame cannot be encoded within `limit`.
pub fn encode_error(
    id: Option<&RequestId>,
    error: &RpcError,
    limit: FrameLimit,
) -> Result<Vec<u8>, EncodeError> {
    let mut writer = JsonWriter::new(b"{\"jsonrpc\":\"2.0\",\"id\":".to_vec(), false);
    match id {
        Some(id) => id.serialize(&mut writer)?,
        None => writer.out.extend_from_slice(b"null"),
    }
    writer.out.extend_from_slice(b",\"error\":");
    error.serialize(&mut writer)?;
    finish(writer.out, limit)
}

/// Why a reply was replaced by a `-32603` error. The
/// server logs it at `error` with the method and counts it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReplyFault {
    /// The encoded reply exceeded the limit: replaced by
    /// `-32603 limit_exceeded` (counted as `oversizeReplies`).
    Oversize {
        /// Encoded length including the `\n`.
        length: usize,
    },
    /// The reply could not be encoded: replaced by `-32603 internal`.
    Encode(EncodeError),
}

/// A reply frame ready to queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedReply {
    /// The frame, including its `\n`.
    pub frame: Vec<u8>,
    /// Set when the handler's outcome was replaced.
    pub fault: Option<ReplyFault>,
    /// The error this frame sends, if it is an error reply.
    pub error: Option<RpcError>,
}

/// Encodes the reply to request `id` within `limit`, applying the
/// outbound-oversize rule: a reply over the limit becomes
/// `-32603 limit_exceeded` with the same id, and a reply that cannot be
/// encoded becomes `-32603 internal`.
///
/// # Errors
///
/// Returns an error only if even the replacement cannot be encoded, which a
/// valid `limit` excludes; the server then closes the connection.
pub fn encode_reply<T: Serialize + ?Sized>(
    id: &RequestId,
    outcome: Result<&T, &RpcError>,
    limit: FrameLimit,
) -> Result<EncodedReply, EncodeError> {
    let attempt = match outcome {
        Ok(result) => encode_success(id, result, limit),
        Err(error) => encode_error(Some(id), error, limit),
    };
    let (replacement, fault) = match attempt {
        Ok(frame) => {
            return Ok(EncodedReply {
                frame,
                fault: None,
                error: outcome.err().cloned(),
            });
        }
        Err(EncodeError::TooLarge { length, .. }) => (
            RpcError::reply_too_large(limit),
            ReplyFault::Oversize { length },
        ),
        Err(other) => (RpcError::internal(), ReplyFault::Encode(other)),
    };
    let frame = encode_error(Some(id), &replacement, limit)?;
    Ok(EncodedReply {
        frame,
        fault: Some(fault),
        error: Some(replacement),
    })
}

fn encode_success<T: Serialize + ?Sized>(
    id: &RequestId,
    result: &T,
    limit: FrameLimit,
) -> Result<Vec<u8>, EncodeError> {
    let mut writer = JsonWriter::new(b"{\"jsonrpc\":\"2.0\",\"id\":".to_vec(), false);
    id.serialize(&mut writer)?;
    writer.out.extend_from_slice(b",\"result\":");
    writer.push_object(result)?;
    finish(writer.out, limit)
}

/// The struct-name prefix `serde_json` uses to smuggle raw text through a
/// serializer (`arbitrary_precision` numbers, `RawValue`).
pub(crate) const SERDE_JSON_PRIVATE: &str = "$serde_json::private::";

/// The struct name (and its single field name) of a `serde_json::Number`
/// under `arbitrary_precision`; the field holds the number's literal.
pub(crate) const SERDE_JSON_NUMBER: &str = "$serde_json::private::Number";

/// Where a [`JsonWriter`] puts its output: the bytes themselves
/// (`Vec<u8>`), or only their count ([`Counter`]).
trait Sink: io::Write {
    /// What [`Sink::begin_key`] hands to [`Sink::end_key`].
    type KeyMark;

    fn put(&mut self, bytes: &[u8]);

    fn put_byte(&mut self, byte: u8);

    fn write_str(&mut self, value: &str) -> Result<(), EncodeError> {
        serde_json::to_writer(self, value).map_err(|error| EncodeError::Custom(error.to_string()))
    }

    /// Called before a member name is serialized.
    fn begin_key(&mut self) -> Self::KeyMark;

    /// The verdict on the member name written since `mark`: it must be a
    /// JSON string, and the decoder refuses a name with the `serde_json`
    /// private prefix (`MapDe::next_key_seed`), so the encoder does too.
    ///
    /// # Errors
    ///
    /// [`EncodeError::NonStringKey`] or [`EncodeError::PrivateToken`].
    fn end_key(&mut self, mark: Self::KeyMark) -> Result<(), EncodeError>;
}

/// The key rule of [`Sink::end_key`], on the bytes written for the name.
fn check_key(written: Option<&[u8]>) -> Result<(), EncodeError> {
    let Some(text) = written.and_then(|key| key.strip_prefix(b"\"")) else {
        return Err(EncodeError::NonStringKey);
    };
    if text.starts_with(SERDE_JSON_PRIVATE.as_bytes()) {
        return Err(EncodeError::PrivateToken);
    }
    Ok(())
}

impl Sink for Vec<u8> {
    /// Where the name starts.
    type KeyMark = usize;

    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }

    fn put_byte(&mut self, byte: u8) {
        self.push(byte);
    }

    fn begin_key(&mut self) -> usize {
        self.len()
    }

    fn end_key(&mut self, start: usize) -> Result<(), EncodeError> {
        check_key(self.get(start..))
    }
}

/// How many leading bytes of a member name [`check_key`] reads: the opening
/// quote and the private prefix.
const KEY_HEAD: usize = SERDE_JSON_PRIVATE.len() + 1;

/// The first bytes written since a point, up to [`KEY_HEAD`]: all a
/// [`Counter`] keeps of the output, so it can check member names.
#[derive(Clone, Copy)]
struct KeyHead {
    bytes: [u8; KEY_HEAD],
    used: usize,
}

impl KeyHead {
    const EMPTY: Self = Self {
        bytes: [0; KEY_HEAD],
        used: 0,
    };

    /// Appends as much of `bytes` as still fits.
    fn record(&mut self, bytes: &[u8]) {
        let room = self.bytes.get_mut(self.used..).unwrap_or_default();
        let take = room.len().min(bytes.len());
        if let (Some(into), Some(from)) = (room.get_mut(..take), bytes.get(..take)) {
            into.copy_from_slice(from);
            self.used = self.used.saturating_add(take);
        }
    }

    fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.used).unwrap_or_default()
    }
}

/// Counts bytes and records a prefix only while encoding a member name.
/// A nested name saves the outer prefix and starts its own. On return,
/// the outer prefix takes as many of those recorded bytes as it still needs,
/// so [`check_key`] sees the same prefix it would see in a `Vec`.
#[derive(Default)]
struct Counter {
    len: usize,
    head: Option<KeyHead>,
}

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.put(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for Counter {
    /// The enclosing name's head, restored when this name ends.
    type KeyMark = Option<KeyHead>;

    fn put(&mut self, bytes: &[u8]) {
        self.len = self.len.saturating_add(bytes.len());
        if let Some(head) = &mut self.head {
            head.record(bytes);
        }
    }

    fn put_byte(&mut self, byte: u8) {
        self.put(&[byte]);
    }

    fn write_str(&mut self, value: &str) -> Result<(), EncodeError> {
        if self.head.is_some() {
            return serde_json::to_writer(self, value)
                .map_err(|error| EncodeError::Custom(error.to_string()));
        }
        self.len = self.len.saturating_add(json_string_size(value));
        Ok(())
    }

    fn begin_key(&mut self) -> Option<KeyHead> {
        self.head.replace(KeyHead::EMPTY)
    }

    fn end_key(&mut self, outer: Option<KeyHead>) -> Result<(), EncodeError> {
        let name = mem::replace(&mut self.head, outer);
        let prefix = name.as_ref().map(KeyHead::as_slice);
        if let (Some(head), Some(prefix)) = (&mut self.head, prefix) {
            head.record(prefix);
        }
        check_key(prefix)
    }
}

/// The checking compact JSON serializer.
struct JsonWriter<S> {
    out: S,
    depth: usize,
    /// Admit [`SERDE_JSON_NUMBER`] structs ([`to_vec_admitting_serde_numbers`]).
    serde_numbers: bool,
}

impl<S: Sink> JsonWriter<S> {
    fn new(out: S, serde_numbers: bool) -> Self {
        Self {
            out,
            depth: 0,
            serde_numbers,
        }
    }

    fn write_integer(&mut self, magnitude: u128, negative: bool) -> Result<(), EncodeError> {
        if magnitude > u128::from(MAX_SAFE_INTEGER) {
            return Err(EncodeError::IntegerOutOfRange);
        }
        let Ok(magnitude) = u64::try_from(magnitude) else {
            return Err(EncodeError::IntegerOutOfRange);
        };
        if negative && magnitude != 0 {
            self.out.put_byte(b'-');
        }
        // The decimal digits, as `to_string` writes them, without allocating.
        serde_json::to_writer(&mut self.out, &magnitude)
            .map_err(|error| EncodeError::Custom(error.to_string()))
    }

    fn write_str(&mut self, value: &str) -> Result<(), EncodeError> {
        self.out.write_str(value)
    }

    fn open(&mut self, bracket: u8) -> Result<(), EncodeError> {
        self.depth = match self.depth.checked_add(1) {
            Some(depth) if depth <= MAX_NESTING => depth,
            _ => return Err(EncodeError::TooDeep),
        };
        self.out.put_byte(bracket);
        Ok(())
    }

    fn close(&mut self, bracket: u8) {
        self.depth = self.depth.saturating_sub(1);
        self.out.put_byte(bracket);
    }

    /// Writes the literal of a `serde_json::Number` after checking it with
    /// the codec's number grammar.
    fn write_serde_number<T: Serialize + ?Sized>(
        &mut self,
        field: &str,
        literal: &T,
    ) -> Result<(), EncodeError> {
        if field != SERDE_JSON_NUMBER {
            return Err(EncodeError::PrivateToken);
        }
        let quoted = to_vec(literal)?;
        let literal = quoted
            .strip_prefix(b"\"")
            .and_then(|rest| rest.strip_suffix(b"\""))
            .ok_or(EncodeError::PrivateToken)?;
        match super::json::parse(literal) {
            Ok(super::json::Value::Number(super::json::Number::Int(value))) => {
                self.write_integer(u128::from(value.unsigned_abs()), value < 0)
            }
            Ok(super::json::Value::Number(super::json::Number::UnsafeInt)) => {
                Err(EncodeError::IntegerOutOfRange)
            }
            Ok(super::json::Value::Number(super::json::Number::Float(value))) => {
                serde_json::to_writer(&mut self.out, &value)
                    .map_err(|error| EncodeError::Custom(error.to_string()))
            }
            Err(super::json::ParseError::NumberOverflow) => Err(EncodeError::NonFiniteNumber),
            Ok(_) | Err(_) => Err(EncodeError::PrivateToken),
        }
    }

    /// Opens `{"variant":` for an externally tagged variant.
    fn open_variant(&mut self, variant: &str) -> Result<(), EncodeError> {
        self.open(b'{')?;
        self.write_str(variant)?;
        self.out.put_byte(b':');
        Ok(())
    }
}

impl<'a, S: Sink> Serializer for &'a mut JsonWriter<S> {
    type Ok = ();
    type Error = EncodeError;
    type SerializeSeq = Compound<'a, S>;
    type SerializeTuple = Compound<'a, S>;
    type SerializeTupleStruct = Compound<'a, S>;
    type SerializeTupleVariant = Compound<'a, S>;
    type SerializeMap = Compound<'a, S>;
    type SerializeStruct = Compound<'a, S>;
    type SerializeStructVariant = Compound<'a, S>;

    fn serialize_bool(self, value: bool) -> Result<(), EncodeError> {
        self.out.put(if value { b"true" } else { b"false" });
        Ok(())
    }

    fn serialize_i8(self, value: i8) -> Result<(), EncodeError> {
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i16(self, value: i16) -> Result<(), EncodeError> {
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i32(self, value: i32) -> Result<(), EncodeError> {
        self.serialize_i64(i64::from(value))
    }

    fn serialize_i64(self, value: i64) -> Result<(), EncodeError> {
        self.write_integer(u128::from(value.unsigned_abs()), value < 0)
    }

    fn serialize_i128(self, value: i128) -> Result<(), EncodeError> {
        self.write_integer(value.unsigned_abs(), value < 0)
    }

    fn serialize_u8(self, value: u8) -> Result<(), EncodeError> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u16(self, value: u16) -> Result<(), EncodeError> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u32(self, value: u32) -> Result<(), EncodeError> {
        self.serialize_u64(u64::from(value))
    }

    fn serialize_u64(self, value: u64) -> Result<(), EncodeError> {
        self.write_integer(u128::from(value), false)
    }

    fn serialize_u128(self, value: u128) -> Result<(), EncodeError> {
        self.write_integer(value, false)
    }

    fn serialize_f32(self, value: f32) -> Result<(), EncodeError> {
        self.serialize_f64(f64::from(value))
    }

    fn serialize_f64(self, value: f64) -> Result<(), EncodeError> {
        if !value.is_finite() {
            return Err(EncodeError::NonFiniteNumber);
        }
        serde_json::to_writer(&mut self.out, &value)
            .map_err(|error| EncodeError::Custom(error.to_string()))
    }

    fn serialize_char(self, value: char) -> Result<(), EncodeError> {
        let mut buffer = [0_u8; 4];
        self.write_str(value.encode_utf8(&mut buffer))
    }

    fn serialize_str(self, value: &str) -> Result<(), EncodeError> {
        self.write_str(value)
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<(), EncodeError> {
        let mut sequence = self.serialize_seq(Some(value.len()))?;
        for byte in value {
            ser::SerializeSeq::serialize_element(&mut sequence, byte)?;
        }
        ser::SerializeSeq::end(sequence)
    }

    fn serialize_none(self) -> Result<(), EncodeError> {
        self.serialize_unit()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), EncodeError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), EncodeError> {
        self.out.put(b"null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), EncodeError> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<(), EncodeError> {
        self.write_str(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<(), EncodeError> {
        if name.starts_with(SERDE_JSON_PRIVATE) {
            return Err(EncodeError::PrivateToken);
        }
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), EncodeError> {
        self.open_variant(variant)?;
        value.serialize(&mut *self)?;
        self.close(b'}');
        Ok(())
    }

    fn serialize_seq(self, _length: Option<usize>) -> Result<Compound<'a, S>, EncodeError> {
        self.open(b'[')?;
        Ok(Compound::new(self, Closing::Array))
    }

    fn serialize_tuple(self, length: usize) -> Result<Compound<'a, S>, EncodeError> {
        self.serialize_seq(Some(length))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        length: usize,
    ) -> Result<Compound<'a, S>, EncodeError> {
        self.serialize_seq(Some(length))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _length: usize,
    ) -> Result<Compound<'a, S>, EncodeError> {
        self.open_variant(variant)?;
        self.open(b'[')?;
        Ok(Compound::new(self, Closing::ArrayInVariant))
    }

    fn serialize_map(self, _length: Option<usize>) -> Result<Compound<'a, S>, EncodeError> {
        self.open(b'{')?;
        Ok(Compound::new(self, Closing::Object))
    }

    fn serialize_struct(
        self,
        name: &'static str,
        length: usize,
    ) -> Result<Compound<'a, S>, EncodeError> {
        if self.serde_numbers && name == SERDE_JSON_NUMBER {
            return Ok(Compound::new(self, Closing::SerdeNumber));
        }
        if name.starts_with(SERDE_JSON_PRIVATE) {
            return Err(EncodeError::PrivateToken);
        }
        self.serialize_map(Some(length))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _length: usize,
    ) -> Result<Compound<'a, S>, EncodeError> {
        self.open_variant(variant)?;
        self.open(b'{')?;
        Ok(Compound::new(self, Closing::ObjectInVariant))
    }
}

#[derive(Clone, Copy)]
enum Closing {
    Array,
    ArrayInVariant,
    Object,
    ObjectInVariant,
    /// A `serde_json::Number`: one field, written as a bare number.
    SerdeNumber,
}

/// An open array or object.
struct Compound<'a, S> {
    writer: &'a mut JsonWriter<S>,
    closing: Closing,
    first: bool,
}

impl<'a, S: Sink> Compound<'a, S> {
    fn new(writer: &'a mut JsonWriter<S>, closing: Closing) -> Self {
        Self {
            writer,
            closing,
            first: true,
        }
    }

    fn separator(&mut self) {
        if self.first {
            self.first = false;
        } else {
            self.writer.out.put_byte(b',');
        }
    }

    fn element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.separator();
        value.serialize(&mut *self.writer)
    }

    fn key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), EncodeError> {
        self.separator();
        let mark = self.writer.out.begin_key();
        let written = key.serialize(&mut *self.writer);
        // Always paired with `begin_key`, so a `Serialize` that swallows
        // this error and goes on still leaves the sink consistent.
        let verdict = self.writer.out.end_key(mark);
        written?;
        verdict?;
        self.writer.out.put_byte(b':');
        Ok(())
    }

    fn value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        value.serialize(&mut *self.writer)
    }

    fn end(self) {
        match self.closing {
            Closing::Array => self.writer.close(b']'),
            Closing::ArrayInVariant => {
                self.writer.close(b']');
                self.writer.close(b'}');
            }
            Closing::Object => self.writer.close(b'}'),
            Closing::ObjectInVariant => {
                self.writer.close(b'}');
                self.writer.close(b'}');
            }
            Closing::SerdeNumber => {}
        }
    }
}

impl<S: Sink> ser::SerializeSeq for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.element(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeTuple for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.element(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeTupleStruct for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.element(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeTupleVariant for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.element(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeMap for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), EncodeError> {
        self.key(key)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        self.value(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeStruct for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), EncodeError> {
        if matches!(self.closing, Closing::SerdeNumber) {
            if !self.first {
                return Err(EncodeError::PrivateToken);
            }
            self.first = false;
            return self.writer.write_serde_number(key, value);
        }
        self.key(key)?;
        self.value(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

impl<S: Sink> ser::SerializeStructVariant for Compound<'_, S> {
    type Ok = ();
    type Error = EncodeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), EncodeError> {
        self.key(key)?;
        self.value(value)
    }

    fn end(self) -> Result<(), EncodeError> {
        Compound::end(self);
        Ok(())
    }
}

#[cfg(test)]
mod differential_tests;
