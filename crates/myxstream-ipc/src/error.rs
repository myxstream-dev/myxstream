//! The wire error model.
//!
//! Every error that reaches a client is one [`RpcError`]: a [`Code`], a
//! [`FixedText`] message and `data` that always carries a [`Kind`] plus the
//! members its (code, kind) pair requires. The constructors below are the
//! only way to build one, so every error is a valid table row by
//! construction.

use std::borrow::Cow;
use std::fmt;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, SerializeStruct, Serializer};

use crate::codec::{JsonPointer, MethodName, Value};
use crate::limits::{FrameLimit, MAX_SAFE_INTEGER};
use crate::text::{CoreText, FixedText};
use crate::types::{Count, ExternalText, Sentence};

/// A JSON-RPC error code. The set is closed.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Code {
    /// `-32700`.
    ParseError,
    /// `-32600`.
    InvalidRequest,
    /// `-32601`.
    MethodNotFound,
    /// `-32602`.
    InvalidParams,
    /// `-32603`.
    InternalError,
    /// `-32001`.
    NotFound,
    /// `-32002`.
    AlreadyExists,
    /// `-32003`.
    Conflict,
    /// `-32004`.
    InvalidState,
    /// `-32005`.
    InvalidValue,
    /// `-32006`.
    Refused,
    /// `-32007`.
    Unavailable,
    /// `-32008`.
    LimitExceeded,
    /// `-32009`.
    Busy,
}

impl Code {
    const ALL: [Self; 14] = [
        Self::ParseError,
        Self::InvalidRequest,
        Self::MethodNotFound,
        Self::InvalidParams,
        Self::InternalError,
        Self::NotFound,
        Self::AlreadyExists,
        Self::Conflict,
        Self::InvalidState,
        Self::InvalidValue,
        Self::Refused,
        Self::Unavailable,
        Self::LimitExceeded,
        Self::Busy,
    ];

    /// The integer on the wire.
    #[must_use]
    pub const fn value(self) -> i32 {
        match self {
            Self::ParseError => -32_700,
            Self::InvalidRequest => -32_600,
            Self::MethodNotFound => -32_601,
            Self::InvalidParams => -32_602,
            Self::InternalError => -32_603,
            Self::NotFound => -32_001,
            Self::AlreadyExists => -32_002,
            Self::Conflict => -32_003,
            Self::InvalidState => -32_004,
            Self::InvalidValue => -32_005,
            Self::Refused => -32_006,
            Self::Unavailable => -32_007,
            Self::LimitExceeded => -32_008,
            Self::Busy => -32_009,
        }
    }

    /// The code whose wire integer is `value`.
    #[must_use]
    pub fn from_value(value: i64) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|code| i64::from(code.value()) == value)
    }
}

macro_rules! token_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $( $(#[$variant_meta:meta])* $variant:ident => $token:literal, )+ }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub enum $name {
            $( $(#[$variant_meta])* $variant, )+
        }

        impl $name {
            /// Every value, in declaration order.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// The `snake_case` wire token.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $token, )+
                }
            }

            /// The value whose wire token is `token`.
            #[must_use]
            pub fn from_token(token: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.as_str() == token)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
    };
}

token_enum! {
    /// `error.data.kind`. The set is closed.
    pub enum Kind {
        /// `-32700`.
        ParseError => "parse_error",
        /// `-32600`.
        InvalidRequest => "invalid_request",
        /// `-32600`, `-32603` or `-32008`.
        LimitExceeded => "limit_exceeded",
        /// `-32601`.
        MethodNotFound => "method_not_found",
        /// `-32602`.
        InvalidParams => "invalid_params",
        /// `-32603`.
        Internal => "internal",
        /// `-32001`.
        NotFound => "not_found",
        /// `-32002`.
        AlreadyExists => "already_exists",
        /// `-32003`.
        Conflict => "conflict",
        /// `-32004`.
        InvalidState => "invalid_state",
        /// `-32005`.
        InvalidValue => "invalid_value",
        /// `-32006`.
        Refused => "refused",
        /// `-32007`.
        Unavailable => "unavailable",
        /// `-32009`.
        Busy => "busy",
    }
}

token_enum! {
    /// `data.reason` of `-32602 invalid_params`. The set is closed.
    pub enum Reason {
        /// A required member is absent.
        Missing => "missing",
        /// A member the DTO does not declare.
        UnknownMember => "unknown_member",
        /// The JSON type is wrong (including a float literal for an integer).
        WrongType => "wrong_type",
        /// `null` for a member that is not nullable.
        NullNotAllowed => "null_not_allowed",
        /// A number outside its declared range.
        OutOfRange => "out_of_range",
        /// A string or binary shorter than its bound.
        TooShort => "too_short",
        /// A string or binary longer than its bound.
        TooLong => "too_long",
        /// An array with fewer items than its bound.
        TooFew => "too_few",
        /// An array or map with more items than its bound.
        TooMany => "too_many",
        /// A string that breaks its grammar or class rules.
        BadFormat => "bad_format",
        /// A repeated item where items must be unique.
        Duplicate => "duplicate",
        /// A value outside a closed enum.
        UnknownValue => "unknown_value",
        /// Opaque JSON nested deeper than its bound.
        TooDeep => "too_deep",
    }
}

token_enum! {
    /// `data.backend` of `unavailable`. The set is closed.
    pub enum Backend {
        /// `PipeWire`.
        Pipewire => "pipewire",
        /// `WirePlumber`.
        Wireplumber => "wireplumber",
        /// The audio daemon (deckd peer).
        Audiod => "audiod",
        /// Stream Deck HID.
        Hid => "hid",
        /// The desktop session.
        Desktop => "desktop",
        /// systemd.
        Systemd => "systemd",
        /// A failed file read, write or durability step.
        Storage => "storage",
        /// deckd's internal serialised profile engine.
        Engine => "engine",
        /// Reserved wire spelling for the retired plugin isolation backend.
        Sandbox => "sandbox",
    }
}

/// One scalar `error.data` member value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataValue {
    /// JSON `null`.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer within `±(2^53 − 1)`.
    Int(i64),
    /// A string: a closed-vocabulary token, an admitted identifier or a
    /// `JsonPointer`, never a path, secret or file content.
    Text(Cow<'static, str>),
    /// An array of scalar values.
    List(DataList),
    /// A flat object of scalar members.
    Object(DataObject),
}

impl DataValue {
    /// Whether the value is a scalar: `null`, a boolean, an integer or a
    /// string.
    #[must_use]
    pub const fn is_scalar(&self) -> bool {
        matches!(
            self,
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Text(_)
        )
    }

    /// The scalar a received JSON value encodes, if it is one.
    fn scalar_from_wire(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(crate::codec::Number::Int(number)) => Self::Int(*number),
            Value::String(text) => Self::Text(Cow::Owned(text.to_owned())),
            Value::Number(_) | Value::Array(_) | Value::Object(_) => return None,
        })
    }

    /// A received `data` member: a scalar, or a list or object within the
    /// wire shapes. Anything else is `None` and the member is ignored.
    fn from_wire(value: &Value) -> Option<Self> {
        match value {
            Value::Array(items) => {
                if items.len() > DataList::MAX_ITEMS {
                    return None;
                }
                let items = items
                    .iter()
                    .map(Self::scalar_from_wire)
                    .collect::<Option<Vec<_>>>()?;
                DataList::new(items).map(Self::List)
            }
            Value::Object(members) => {
                if members.len() > DataObject::MAX_MEMBERS {
                    return None;
                }
                let members = members
                    .iter()
                    .map(|(name, value)| {
                        Self::scalar_from_wire(value)
                            .map(|value| (Cow::Owned(name.to_owned()), value))
                    })
                    .collect::<Option<Vec<_>>>()?;
                DataObject::new(members).map(Self::Object)
            }
            scalar => Self::scalar_from_wire(scalar),
        }
    }
}

/// A `data` member that is an array of scalar values, at most
/// [`DataList::MAX_ITEMS`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DataList(Vec<DataValue>);

impl DataList {
    /// The most items a list may hold.
    pub const MAX_ITEMS: usize = 64;

    /// The list, if it has at most 64 items and every item is a scalar.
    #[must_use]
    pub fn new(items: Vec<DataValue>) -> Option<Self> {
        (items.len() <= Self::MAX_ITEMS && items.iter().all(DataValue::is_scalar))
            .then_some(Self(items))
    }

    /// The items.
    #[must_use]
    pub fn items(&self) -> &[DataValue] {
        &self.0
    }
}

/// A `data` member that is a flat object of scalar members: at most
/// [`DataObject::MAX_MEMBERS`], unique names of 1–128 bytes of
/// `[A-Za-z0-9._-]` (the member name alphabet), in insertion order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DataObject(Vec<(Cow<'static, str>, DataValue)>);

impl DataObject {
    /// The most members an object may hold.
    pub const MAX_MEMBERS: usize = 16;

    /// The object, if it is within the shape.
    #[must_use]
    pub fn new(members: Vec<(Cow<'static, str>, DataValue)>) -> Option<Self> {
        let valid = members.len() <= Self::MAX_MEMBERS
            && members.iter().enumerate().all(|(index, (name, value))| {
                is_member_name(name)
                    && value.is_scalar()
                    && members
                        .iter()
                        .take(index)
                        .all(|(earlier, _)| earlier != name)
            });
        valid.then_some(Self(members))
    }

    /// The member called `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&DataValue> {
        self.0
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value))
    }

    /// The members, in insertion order.
    #[must_use]
    pub fn members(&self) -> &[(Cow<'static, str>, DataValue)] {
        &self.0
    }
}

/// The member name alphabet: 1–128 bytes of `[A-Za-z0-9._-]`.
fn is_member_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl From<DataList> for DataValue {
    fn from(value: DataList) -> Self {
        Self::List(value)
    }
}

impl From<DataObject> for DataValue {
    fn from(value: DataObject) -> Self {
        Self::Object(value)
    }
}

impl From<Count> for DataValue {
    fn from(value: Count) -> Self {
        // A `Count` is at most 2^53 − 1, so it always fits.
        Self::Int(i64::try_from(value.get()).unwrap_or(i64::MAX))
    }
}

impl From<bool> for DataValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&'static str> for DataValue {
    fn from(value: &'static str) -> Self {
        Self::Text(Cow::Borrowed(value))
    }
}

impl From<String> for DataValue {
    fn from(value: String) -> Self {
        Self::Text(Cow::Owned(value))
    }
}

impl<T: Into<Self>> From<Option<T>> for DataValue {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

impl Serialize for DataValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Text(value) => serializer.serialize_str(value),
            Self::List(list) => {
                let mut sequence = serializer.serialize_seq(Some(list.0.len()))?;
                for item in &list.0 {
                    sequence.serialize_element(item)?;
                }
                sequence.end()
            }
            Self::Object(object) => {
                let mut map = serializer.serialize_map(Some(object.0.len()))?;
                for (name, value) in &object.0 {
                    map.serialize_entry(name.as_ref(), value)?;
                }
                map.end()
            }
        }
    }
}

/// `error.data`: the kind first, then the members in insertion order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ErrorData {
    kind: Kind,
    members: Vec<(Cow<'static, str>, DataValue)>,
}

impl ErrorData {
    /// The error kind.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The member named `name`, other than `kind`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&DataValue> {
        self.members
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value))
    }

    /// The text member named `name`, or `None` when it is absent or has a
    /// different wire type.
    #[must_use]
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(DataValue::Text(value)) => Some(value),
            _ => None,
        }
    }

    /// The members other than `kind`, in insertion order (for a received
    /// error: the order of the received object). The CLI writes them in this
    /// order after the message.
    #[must_use]
    pub fn members(&self) -> &[(Cow<'static, str>, DataValue)] {
        &self.members
    }

    fn set(&mut self, name: Cow<'static, str>, value: DataValue) {
        if name == "kind" {
            return;
        }
        if let Some(slot) = self.members.iter_mut().find(|(key, _)| *key == name) {
            slot.1 = value;
        } else {
            self.members.push((name, value));
        }
    }
}

impl Serialize for ErrorData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.members.len().saturating_add(1)))?;
        map.serialize_entry("kind", &self.kind)?;
        for (key, value) in &self.members {
            map.serialize_entry(key.as_ref(), value)?;
        }
        map.end()
    }
}

/// The `message` of an error object.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Message {
    /// A known fixed text; the only form a daemon sends.
    Fixed(FixedText),
    /// A received text this build does not know (client side): accepted
    /// when it is a valid `Sentence` that also passes the `ExternalText`
    /// character exclusions. Clients never branch on `message`.
    Unrecognised(Sentence),
}

impl Message {
    fn as_str(&self) -> &str {
        match self {
            Self::Fixed(text) => text.as_str(),
            Self::Unrecognised(text) => text.as_str(),
        }
    }
}

/// The error object of an error reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RpcError {
    code: Code,
    message: Message,
    data: ErrorData,
}

impl RpcError {
    fn new(code: Code, message: impl Into<FixedText>, kind: Kind) -> Self {
        Self {
            code,
            message: Message::Fixed(message.into()),
            data: ErrorData {
                kind,
                members: Vec::new(),
            },
        }
    }

    fn member(mut self, name: &'static str, value: impl Into<DataValue>) -> Self {
        self.data.set(Cow::Borrowed(name), value.into());
        self
    }

    /// `-32700 parse_error`.
    #[must_use]
    pub fn parse_error() -> Self {
        Self::new(Code::ParseError, CoreText::InvalidJson, Kind::ParseError)
    }

    /// `-32600 invalid_request`.
    #[must_use]
    pub fn invalid_request() -> Self {
        Self::new(
            Code::InvalidRequest,
            CoreText::InvalidRequest,
            Kind::InvalidRequest,
        )
    }

    /// `-32600 limit_exceeded`: an inbound frame over `limit`, also
    /// what a client returns for a request it refuses to send.
    #[must_use]
    pub fn request_too_large(limit: FrameLimit) -> Self {
        Self::new(
            Code::InvalidRequest,
            CoreText::RequestTooLarge,
            Kind::LimitExceeded,
        )
        .member("limit", frame_limit_value(limit))
    }

    /// `-32601 method_not_found` with `data.method`.
    #[must_use]
    pub fn method_not_found(method: &MethodName) -> Self {
        Self::new(
            Code::MethodNotFound,
            CoreText::MethodNotFound,
            Kind::MethodNotFound,
        )
        .member("method", method.as_str().to_owned())
    }

    /// `-32602 invalid_params` with `data.path` and `data.reason`.
    #[must_use]
    pub fn invalid_params(path: &JsonPointer, reason: Reason) -> Self {
        Self::new(
            Code::InvalidParams,
            CoreText::InvalidParameter,
            Kind::InvalidParams,
        )
        .member("path", path.as_str().to_owned())
        .member("reason", reason.as_str())
    }

    /// `-32603 internal`: a bug. The cause is logged by the caller, never
    /// sent.
    #[must_use]
    pub fn internal() -> Self {
        Self::new(Code::InternalError, CoreText::Internal, Kind::Internal)
    }

    /// `-32603 limit_exceeded`: an encoded reply over `limit`.
    #[must_use]
    pub fn reply_too_large(limit: FrameLimit) -> Self {
        Self::new(
            Code::InternalError,
            CoreText::ReplyTooLarge,
            Kind::LimitExceeded,
        )
        .member("limit", frame_limit_value(limit))
    }

    /// `-32001 not_found` for `entity` (closed per daemon doc). Add the
    /// entity's key members with [`RpcError::with`].
    #[must_use]
    pub fn not_found(text: impl Into<FixedText>, entity: &'static str) -> Self {
        Self::new(Code::NotFound, text, Kind::NotFound).member("entity", entity)
    }

    /// `-32002 already_exists` for `entity`; `id` is optional.
    #[must_use]
    pub fn already_exists(text: impl Into<FixedText>, entity: &'static str) -> Self {
        Self::new(Code::AlreadyExists, text, Kind::AlreadyExists).member("entity", entity)
    }

    /// `-32003 conflict` with the CAS scope's `currentRevision`.
    #[must_use]
    pub fn conflict(text: impl Into<FixedText>, current_revision: Count) -> Self {
        Self::new(Code::Conflict, text, Kind::Conflict).member("currentRevision", current_revision)
    }

    /// `-32004 invalid_state`.
    #[must_use]
    pub fn invalid_state(text: impl Into<FixedText>) -> Self {
        Self::new(Code::InvalidState, text, Kind::InvalidState)
    }

    /// `-32005 invalid_value` with `rule` (closed per site). Add `path` with
    /// [`RpcError::with_path`] where one member is to blame.
    #[must_use]
    pub fn invalid_value(text: impl Into<FixedText>, rule: &'static str) -> Self {
        Self::new(Code::InvalidValue, text, Kind::InvalidValue).member("rule", rule)
    }

    /// `-32006 refused`.
    #[must_use]
    pub fn refused(text: impl Into<FixedText>) -> Self {
        Self::new(Code::Refused, text, Kind::Refused)
    }

    /// `-32007 unavailable`. `backend` and `status` are optional members.
    #[must_use]
    pub fn unavailable(text: impl Into<FixedText>) -> Self {
        Self::new(Code::Unavailable, text, Kind::Unavailable)
    }

    /// `-32008 limit_exceeded` for `entity` at `limit`.
    #[must_use]
    pub fn limit_exceeded(text: impl Into<FixedText>, entity: &'static str, limit: Count) -> Self {
        Self::new(Code::LimitExceeded, text, Kind::LimitExceeded)
            .member("entity", entity)
            .member("limit", limit)
    }

    /// `-32009 busy`.
    #[must_use]
    pub fn busy(text: impl Into<FixedText>) -> Self {
        Self::new(Code::Busy, text, Kind::Busy)
    }

    /// Adds or replaces a site-specific `data` member.
    ///
    /// `kind` and the members this error's (code, kind) row requires
    /// (`limit`, `method`, `path`, `reason`, `entity`, `currentRevision`,
    /// `rule`) are set by the constructor and never replaced: a call naming
    /// one is a bug. It is logged at `error` and ignored in every profile,
    /// so a daemon never aborts over it.
    #[must_use]
    pub fn with(self, name: &'static str, value: impl Into<DataValue>) -> Self {
        let reserved =
            name == "kind" || required_members(self.code, self.data.kind).contains(&name);
        if reserved {
            tracing::error!(
                member = name,
                kind = self.data.kind.as_str(),
                "ignored an attempt to replace a required error data member"
            );
            self
        } else {
            self.member(name, value)
        }
    }

    /// Adds `data.backend` (`unavailable`).
    #[must_use]
    pub fn with_backend(self, backend: Backend) -> Self {
        self.with("backend", backend.as_str())
    }

    /// Adds `data.path` (for example `invalid_value`).
    #[must_use]
    pub fn with_path(self, path: &JsonPointer) -> Self {
        self.with("path", path.as_str().to_owned())
    }

    /// The error code.
    #[must_use]
    pub const fn code(&self) -> Code {
        self.code
    }

    /// The error kind.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.data.kind
    }

    /// The fixed message, or `None` for a received text this build does
    /// not know.
    #[must_use]
    pub const fn message(&self) -> Option<FixedText> {
        match &self.message {
            Message::Fixed(text) => Some(*text),
            Message::Unrecognised(_) => None,
        }
    }

    /// The fixed site identifier of the message when this layer has an
    /// exact mapping for it. Unknown peer text has no identifier.
    #[must_use]
    pub const fn fixed_identifier(&self) -> Option<&'static str> {
        match self.message() {
            Some(FixedText::Deck(crate::dto::deck::DeckText::ConfigurationChanged)) => Some("DE10"),
            Some(FixedText::Helper(text)) => Some(text.site()),
            _ => None,
        }
    }

    /// The message text, as the CLI prints it after `myxstream: `.
    #[must_use]
    pub fn message_text(&self) -> &str {
        self.message.as_str()
    }

    /// The `data` object.
    #[must_use]
    pub const fn data(&self) -> &ErrorData {
        &self.data
    }

    /// Decodes a received error object (client side). Unknown members and
    /// `data` members outside the wire shapes (scalars, lists of
    /// scalars, flat objects of scalars) are ignored. The code, the (code,
    /// kind) pair and the row's required `data` members must be valid; the
    /// message is a known fixed text or else a `Sentence` that passes the
    /// `ExternalText` exclusions.
    pub(crate) fn from_wire(value: &Value) -> Option<Self> {
        let code = match value.member("code")? {
            Value::Number(crate::codec::Number::Int(code)) => Code::from_value(*code)?,
            _ => return None,
        };
        let message = match value.member("message")? {
            Value::String(text) => match FixedText::from_wire(text) {
                Some(fixed) => Message::Fixed(fixed),
                None if ExternalText::<1024>::new(text.as_str()).is_ok() => {
                    Message::Unrecognised(Sentence::new(text.as_str()).ok()?)
                }
                None => return None,
            },
            _ => return None,
        };
        let Value::Object(members) = value.member("data")? else {
            return None;
        };
        let kind = match value.member("data").and_then(|data| data.member("kind")) {
            Some(Value::String(token)) => Kind::from_token(token)?,
            _ => return None,
        };
        if !pair_is_valid(code, kind) {
            return None;
        }
        let mut data = ErrorData {
            kind,
            members: Vec::new(),
        };
        for (key, member) in members {
            // A member outside the wire shapes is ignored, like an
            // unknown one.
            if let Some(value) = DataValue::from_wire(member) {
                data.set(Cow::Owned(key.to_owned()), value);
            }
        }
        let error = Self {
            code,
            message,
            data,
        };
        error.has_required_members().then_some(error)
    }

    fn has_required_members(&self) -> bool {
        let text = |name| matches!(self.data.get(name), Some(DataValue::Text(_)));
        let count = |name| {
            matches!(self.data.get(name), Some(DataValue::Int(value))
                if value.unsigned_abs() <= MAX_SAFE_INTEGER && *value >= 0)
        };
        match (self.code, self.data.kind) {
            (Code::InvalidRequest | Code::InternalError, Kind::LimitExceeded) => count("limit"),
            (_, Kind::MethodNotFound) => text("method"),
            (_, Kind::InvalidParams) => {
                text("path")
                    && matches!(self.data.get("reason"),
                        Some(DataValue::Text(token)) if Reason::from_token(token).is_some())
            }
            (_, Kind::NotFound | Kind::AlreadyExists) => text("entity"),
            (_, Kind::Conflict) => count("currentRevision"),
            (_, Kind::InvalidValue) => text("rule"),
            (_, Kind::LimitExceeded) => text("entity") && count("limit"),
            _ => true,
        }
    }
}

/// The `data` members (besides `kind`) the (code, kind) row requires.
fn required_members(code: Code, kind: Kind) -> &'static [&'static str] {
    match (code, kind) {
        (Code::InvalidRequest | Code::InternalError, Kind::LimitExceeded) => &["limit"],
        (_, Kind::MethodNotFound) => &["method"],
        (_, Kind::InvalidParams) => &["path", "reason"],
        (_, Kind::NotFound | Kind::AlreadyExists) => &["entity"],
        (_, Kind::Conflict) => &["currentRevision"],
        (_, Kind::InvalidValue) => &["rule"],
        (_, Kind::LimitExceeded) => &["entity", "limit"],
        _ => &[],
    }
}

/// Whether (code, kind) is a row of the closed error table.
fn pair_is_valid(code: Code, kind: Kind) -> bool {
    matches!(
        (code, kind),
        (Code::ParseError, Kind::ParseError)
            | (
                Code::InvalidRequest,
                Kind::InvalidRequest | Kind::LimitExceeded
            )
            | (Code::MethodNotFound, Kind::MethodNotFound)
            | (Code::InvalidParams, Kind::InvalidParams)
            | (Code::InternalError, Kind::Internal | Kind::LimitExceeded)
            | (Code::NotFound, Kind::NotFound)
            | (Code::AlreadyExists, Kind::AlreadyExists)
            | (Code::Conflict, Kind::Conflict)
            | (Code::InvalidState, Kind::InvalidState)
            | (Code::InvalidValue, Kind::InvalidValue)
            | (Code::Refused, Kind::Refused)
            | (Code::Unavailable, Kind::Unavailable)
            | (Code::LimitExceeded, Kind::LimitExceeded)
            | (Code::Busy, Kind::Busy)
    )
}

fn frame_limit_value(limit: FrameLimit) -> DataValue {
    DataValue::Int(i64::try_from(limit.get()).unwrap_or(i64::MAX))
}

impl fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message.as_str())
    }
}

impl std::error::Error for RpcError {}

impl Serialize for RpcError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("RpcError", 3)?;
        object.serialize_field("code", &self.code.value())?;
        object.serialize_field("message", self.message.as_str())?;
        object.serialize_field("data", &self.data)?;
        object.end()
    }
}

/// Maps a library error that can reach a client to exactly one wire error.
pub trait ToRpc {
    /// The wire error for `self`.
    fn to_rpc(&self) -> RpcError;
}

#[cfg(test)]
mod tests;
