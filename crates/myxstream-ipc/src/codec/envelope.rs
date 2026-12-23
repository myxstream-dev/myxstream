//! JSON-RPC 2.0 envelopes and request admission.

use std::fmt;

use serde::{Deserialize, Serialize, Serializer};

use super::de::{DecodeError, decode};
use super::json::{Number, ParseError, Value, parse};
use crate::error::RpcError;
use crate::limits::{MAX_METHOD_BYTES, MAX_REQUEST_ID_CHARS, MAX_SAFE_INTEGER};

/// A request id: an integer `0…2^53−1`, or a string of 1–64
/// characters in U+0021–U+007E other than `"` and `\`. It is echoed in the
/// reply as the same JSON value.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum RequestId {
    /// An integer id. Product clients number their requests from 1.
    Number(u64),
    /// A string id.
    String(String),
}

impl RequestId {
    /// An integer id, if it is within `0…2^53−1`.
    #[must_use]
    pub const fn number(value: u64) -> Option<Self> {
        if value <= MAX_SAFE_INTEGER {
            Some(Self::Number(value))
        } else {
            None
        }
    }

    /// A string id, if it is 1–64 characters in U+0021–U+007E other than `"`
    /// and `\`.
    #[must_use]
    pub fn string(value: &str) -> Option<Self> {
        let length_ok = (1..=MAX_REQUEST_ID_CHARS).contains(&value.len());
        let chars_ok = value
            .bytes()
            .all(|byte| matches!(byte, 0x21..=0x7e) && byte != b'"' && byte != b'\\');
        (length_ok && chars_ok).then(|| Self::String(value.to_owned()))
    }

    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Number(Number::Int(number)) => Self::number(u64::try_from(*number).ok()?),
            Value::String(text) => Self::string(text),
            _ => None,
        }
    }
}

impl Serialize for RequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(number) => serializer.serialize_u64(*number),
            Self::String(text) => serializer.serialize_str(text),
        }
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(formatter, "{number}"),
            Self::String(text) => formatter.write_str(text),
        }
    }
}

/// A method or notification name: lowerCamel segments joined by
/// `.`, at least two segments, at most 128 bytes.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct MethodName(String);

impl MethodName {
    /// The name, if it matches `^[a-z][a-zA-Z0-9]*(\.[a-z][a-zA-Z0-9]*)+$`
    /// and is at most 128 bytes.
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        let mut segments = name.split('.');
        let first_ok = segments.next().is_some_and(is_lower_camel_segment);
        let mut rest = segments.peekable();
        let has_more = rest.peek().is_some();
        let rest_ok = rest.all(is_lower_camel_segment);
        (name.len() <= MAX_METHOD_BYTES && first_ok && has_more && rest_ok)
            .then(|| Self(name.to_owned()))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_lower_camel_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric())
}

impl fmt::Display for MethodName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for MethodName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// A `params`, `result` or notification `params` object, decoded on demand
/// into its DTO.
#[derive(Clone, Debug, PartialEq)]
pub struct Payload(pub(super) Value);

static EMPTY_OBJECT: Value = Value::Object(Vec::new());

impl Payload {
    /// Decodes the object into `T`. The error's `path` is
    /// relative to this object.
    ///
    /// # Errors
    ///
    /// Returns the first violation in input order.
    pub fn decode<'de, T: Deserialize<'de>>(&'de self) -> Result<T, DecodeError> {
        decode(&self.0)
    }
}

/// An admitted request.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    id: RequestId,
    method: MethodName,
    pub(super) params: Option<Payload>,
}

impl Request {
    /// The request id, echoed in the reply.
    #[must_use]
    pub const fn id(&self) -> &RequestId {
        &self.id
    }

    /// The method name, already known to the daemon's table.
    #[must_use]
    pub const fn method(&self) -> &MethodName {
        &self.method
    }

    /// Decodes `params` into the method's params DTO. An
    /// absent `params` decodes exactly as `{}`.
    ///
    /// # Errors
    ///
    /// Returns the first violation in input order; map it with
    /// [`crate::error::ToRpc`] to `-32602 invalid_params`.
    pub fn params<'de, T: Deserialize<'de>>(&'de self) -> Result<T, DecodeError> {
        match &self.params {
            Some(params) => params.decode(),
            None => decode(&EMPTY_OBJECT),
        }
    }
}

/// An empty params DTO: accepts only an absent `params` or `{}`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

/// A frame refused at admission: answer `error` with
/// `id` (`null` when absent) and keep the connection open.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rejection {
    id: Option<RequestId>,
    error: RpcError,
}

impl Rejection {
    fn new(id: Option<RequestId>, error: RpcError) -> Self {
        Self { id, error }
    }

    /// The id to echo, or `None` for `id: null`.
    #[must_use]
    pub const fn id(&self) -> Option<&RequestId> {
        self.id.as_ref()
    }

    /// The error to answer.
    #[must_use]
    pub const fn error(&self) -> &RpcError {
        &self.error
    }
}

/// Admits one request frame (without its `\n`) through the admission checks
/// in order. `frame` comes from [`super::FrameSplitter::requests`], so a frame
/// over `maxRequestBytes` is that splitter's oversize event, and decoding the
/// params is [`Request::params`]. `is_known` is the daemon's method table.
///
/// # Errors
///
/// Returns the reply for the first failing check.
pub fn admit(
    frame: &[u8],
    is_known: impl FnOnce(&MethodName) -> bool,
) -> Result<Request, Rejection> {
    // Empty line, invalid UTF-8 or JSON, strict-parse failure.
    let value = parse(frame).map_err(|_| Rejection::new(None, RpcError::parse_error()))?;
    admit_value(value, is_known)
}

/// The admission checks on an already parsed frame.
fn admit_value(
    value: Value,
    is_known: impl FnOnce(&MethodName) -> bool,
) -> Result<Request, Rejection> {
    // A batch or any non-object.
    let Value::Object(members) = value else {
        return Err(Rejection::new(None, RpcError::invalid_request()));
    };
    // The id (absent means a client notification).
    let id = members
        .iter()
        .find_map(|(key, value)| (key == "id").then_some(value))
        .and_then(RequestId::from_value)
        .ok_or_else(|| Rejection::new(None, RpcError::invalid_request()))?;
    // The rest of the envelope.
    let mut jsonrpc_ok = false;
    let mut method = None;
    let mut params = None;
    let mut envelope_ok = true;
    for (key, member) in members {
        match key.as_str() {
            "jsonrpc" => jsonrpc_ok = member == Value::String("2.0".to_owned()),
            "id" => {}
            "method" => match member {
                Value::String(name) => method = MethodName::new(&name),
                _ => envelope_ok = false,
            },
            "params" => match member {
                object @ Value::Object(_) => params = Some(Payload(object)),
                _ => envelope_ok = false,
            },
            _ => envelope_ok = false,
        }
    }
    let method = match method {
        Some(method) if jsonrpc_ok && envelope_ok => method,
        _ => return Err(Rejection::new(Some(id), RpcError::invalid_request())),
    };
    // The daemon's method table.
    if !is_known(&method) {
        let error = RpcError::method_not_found(&method);
        return Err(Rejection::new(Some(id), error));
    }
    Ok(Request { id, method, params })
}

/// One frame a client receives.
#[derive(Clone, Debug, PartialEq)]
pub enum Inbound {
    /// A success reply; `result` is always an object.
    Success {
        /// The request's id.
        id: RequestId,
        /// The result object.
        result: Payload,
    },
    /// An error reply. `id` is `None` for `id: null`.
    Failure {
        /// The request's id, if the daemon could determine it.
        id: Option<RequestId>,
        /// The error object.
        error: RpcError,
    },
    /// A notification; `params` is always an object.
    Notification {
        /// The notification method.
        method: MethodName,
        /// The params object.
        params: Payload,
    },
}

/// Why a frame a client received is not a valid reply or notification. A
/// client treats any of these as `DaemonUnavailable(InvalidReply)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum InboundError {
    /// The frame is not strict JSON.
    #[error("reply frame is not strict JSON: {0}")]
    Parse(#[from] ParseError),
    /// The frame is not a valid reply or notification envelope.
    #[error("reply frame is not a valid envelope")]
    Envelope,
    /// The error object is not valid.
    #[error("reply frame carries an invalid error object")]
    ErrorObject,
}

/// Parses one frame a client received (without its `\n`). Unknown envelope
/// members are ignored (W5); the discriminating members must be exact.
///
/// # Errors
///
/// Returns why the frame is not a valid reply or notification.
pub fn parse_inbound(frame: &[u8]) -> Result<Inbound, InboundError> {
    inbound_from_value(parse(frame)?)
}

/// [`parse_inbound`] on an already parsed frame.
fn inbound_from_value(value: Value) -> Result<Inbound, InboundError> {
    if value.member("jsonrpc") != Some(&Value::String("2.0".to_owned())) {
        return Err(InboundError::Envelope);
    }
    let Value::Object(members) = value else {
        return Err(InboundError::Envelope);
    };
    let mut id = None;
    let mut method = None;
    let mut params = None;
    let mut result = None;
    let mut error = None;
    for (key, member) in members {
        match key.as_str() {
            "id" => id = Some(member),
            "method" => method = Some(member),
            "params" => params = Some(member),
            "result" => result = Some(member),
            "error" => error = Some(member),
            _ => {}
        }
    }
    match (id, method, params, result, error) {
        (None, Some(Value::String(method)), Some(params @ Value::Object(_)), None, None) => {
            let method = MethodName::new(&method).ok_or(InboundError::Envelope)?;
            Ok(Inbound::Notification {
                method,
                params: Payload(params),
            })
        }
        (Some(id), None, None, Some(result @ Value::Object(_)), None) => Ok(Inbound::Success {
            id: RequestId::from_value(&id).ok_or(InboundError::Envelope)?,
            result: Payload(result),
        }),
        (Some(id), None, None, None, Some(error)) => {
            let id = match id {
                Value::Null => None,
                other => Some(RequestId::from_value(&other).ok_or(InboundError::Envelope)?),
            };
            let error = RpcError::from_wire(&error).ok_or(InboundError::ErrorObject)?;
            Ok(Inbound::Failure { id, error })
        }
        _ => Err(InboundError::Envelope),
    }
}

/// One frame received on the symmetric inspector helper channel:
/// both peers send requests and notifications there, and each answers the
/// requests it receives.
#[derive(Clone, Debug, PartialEq)]
pub enum PeerInbound {
    /// A request from the other peer, admitted as [`admit`] admits one.
    Request(Request),
    /// A notification from the other peer. Client notifications are
    /// allowed on this channel; an unknown method is the
    /// receiver's to ignore.
    Notification {
        /// The notification method.
        method: MethodName,
        /// The params object.
        params: Payload,
    },
    /// A reply to a request this peer sent.
    Reply(Inbound),
}

/// Why a frame received on the helper channel was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PeerRefusal {
    /// A malformed request or notification: answer it exactly as a server
    /// would (`id: null` when no id could be
    /// determined) and keep the channel open.
    Answer(Rejection),
    /// A malformed reply: the channel is closed as `InvalidReply`.
    Reply(InboundError),
}

/// Classifies one frame (without its `\n`) received on the symmetric
/// helper channel and admits it.
///
/// - A frame with a `method` and an `id` is a request, admitted
///   exactly as [`admit`] does, with `is_known` as this peer's method table.
/// - A frame with a `method` and no `id` is a notification. Its envelope is
///   exact: `jsonrpc` `"2.0"`, `method` in the method-name grammar, an
///   object `params`, and no other member; anything else is answered
///   `-32600` with `id: null`, as an invalid method name answers a request.
/// - Any other object is a reply, read as [`parse_inbound`] reads one.
///
/// # Errors
///
/// Returns how to answer a refused request or notification, or why a
/// reply is invalid.
pub fn admit_peer(
    frame: &[u8],
    is_known: impl FnOnce(&MethodName) -> bool,
) -> Result<PeerInbound, PeerRefusal> {
    let value = parse(frame)
        .map_err(|_| PeerRefusal::Answer(Rejection::new(None, RpcError::parse_error())))?;
    let (has_method, has_id) = match &value {
        Value::Object(members) => (
            members.iter().any(|(key, _)| key == "method"),
            members.iter().any(|(key, _)| key == "id"),
        ),
        _ => {
            return Err(PeerRefusal::Answer(Rejection::new(
                None,
                RpcError::invalid_request(),
            )));
        }
    };
    match (has_method, has_id) {
        (true, true) => admit_value(value, is_known)
            .map(PeerInbound::Request)
            .map_err(PeerRefusal::Answer),
        (true, false) => peer_notification(value)
            .ok_or_else(|| PeerRefusal::Answer(Rejection::new(None, RpcError::invalid_request()))),
        (false, _) => inbound_from_value(value)
            .map(PeerInbound::Reply)
            .map_err(PeerRefusal::Reply),
    }
}

/// The notification envelope, exact (no unknown member).
fn peer_notification(value: Value) -> Option<PeerInbound> {
    let Value::Object(members) = value else {
        return None;
    };
    let mut jsonrpc_ok = false;
    let mut method = None;
    let mut params = None;
    for (key, member) in members {
        match (key.as_str(), member) {
            ("jsonrpc", member) => jsonrpc_ok = member == Value::String("2.0".to_owned()),
            ("method", Value::String(name)) => method = MethodName::new(&name),
            ("params", object @ Value::Object(_)) => params = Some(Payload(object)),
            _ => return None,
        }
    }
    match (jsonrpc_ok, method, params) {
        (true, Some(method), Some(params)) => Some(PeerInbound::Notification { method, params }),
        _ => None,
    }
}
