//! Exit classes and error texts.
//!
//! Every failure after parsing is one [`CliError`]; the dispatcher reports
//! its [`CliError::message`] through the reporting primitive (always logged
//! and printed to stderr) and exits with
//! [`CliError::exit_code`]. Grammar errors (exit 2) never get here.

use myxstream_ipc::client::{ClientError, Daemon, Reason, sanitise_for_display};
use myxstream_ipc::error::{Code, DataValue, ErrorData, Kind, RpcError};
use serde::Serialize;
use serde::ser::SerializeMap as _;
use serde_json::{Map, Value};

use crate::output::PlainValue;

const REQUEST_TOO_LARGE: &str = "myxstream: The request exceeds the frame size limit.";

/// A post-parse failure, by class.
#[derive(Debug)]
pub(crate) enum CliError {
    /// A local list lookup missed (`KeyError`): `no such channel or mix: <id>`.
    UnknownId(String),
    /// A local error with its full text after `myxstream: ` (`LevelError`,
    /// `DeckParamsError`, a native validator's text, a surface action or
    /// `diagnostics` failure). The texts are fixed.
    Local(String),
    /// A malformed value detected after parsing.
    InvalidValue(String),
    /// A missing entity discovered by a CLI lookup.
    NotFound(String),
    /// A missing effect in an Input Channel's chain.
    MissingEffect { id: String, channel: String },
    /// A missing deck named by the serial it was looked up with.
    UnknownSerial { message: String, wire: RpcError },
    /// An error object from a daemon.
    Daemon(RpcError),
    /// A request over the daemon's `maxRequestBytes`, refused locally.
    RequestTooLarge,
    /// The daemon could not answer.
    Unavailable { daemon: Daemon, reason: Reason },
    /// A defect or an unbuilt leaf: exit 1, logged. Its text names what is
    /// missing and never carries user or daemon data.
    Internal(String),
    /// Notices shown in JSON alongside the original error.
    WithData {
        error: Box<Self>,
        data: Map<String, Value>,
    },
}

impl CliError {
    /// The exit status of the class.
    pub(crate) const fn exit_code(&self) -> u8 {
        match self {
            Self::Unavailable {
                reason: Reason::NotRunning | Reason::WentAway | Reason::Timeout,
                ..
            } => 3,
            Self::WithData { error, .. } => error.exit_code(),
            _ => 1,
        }
    }

    /// The reported text, `myxstream: …`.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::UnknownId(id) => format!("myxstream: no such channel or mix: {id}"),
            Self::Local(text)
            | Self::InvalidValue(text)
            | Self::NotFound(text)
            | Self::UnknownSerial { message: text, .. } => format!("myxstream: {text}"),
            Self::MissingEffect { id, channel } => format!(
                "myxstream: No such effect. (entity=\"effect\", id={}, channelId={})",
                quoted(id),
                quoted(channel)
            ),
            Self::Daemon(error) => render_daemon_error(error),
            Self::RequestTooLarge => REQUEST_TOO_LARGE.to_owned(),
            Self::Unavailable { daemon, reason } => {
                let (name, unit) = match daemon {
                    Daemon::Audio => ("audio", "myxstream-audiod"),
                    Daemon::Deck => ("deck", "myxstream-deckd"),
                };
                match reason {
                    Reason::NotRunning => format!(
                        "myxstream: the {name} daemon is not running (start it with: systemctl --user start {unit})"
                    ),
                    Reason::WentAway | Reason::Timeout => {
                        format!("myxstream: the {name} daemon went away")
                    }
                    Reason::InvalidReply | Reason::Incompatible => {
                        format!("myxstream: invalid {name} daemon response")
                    }
                }
            }
            Self::Internal(text) => format!("myxstream: internal error: {text}"),
            Self::WithData { error, .. } => error.message(),
        }
    }

    /// A local lookup failure whose JSON data identifies the missing item.
    pub(crate) fn not_found(entity: &'static str, id: &str, message: String) -> Self {
        Self::NotFound(message).with_data(Map::from_iter([
            (String::from("entity"), Value::from(entity)),
            (String::from("id"), Value::from(id)),
        ]))
    }

    /// Attaches CLI notices or lookup details to the JSON form while retaining the original
    /// exit status, plain message and logging summary.
    pub(crate) fn with_data(self, data: Map<String, Value>) -> Self {
        if data.is_empty() {
            self
        } else {
            Self::WithData {
                error: Box::new(self),
                data,
            }
        }
    }

    /// The script-facing error envelope.
    pub(crate) fn json_message(&self, plain: &str) -> Option<String> {
        let effect_data;
        let (cause, notices) = match self {
            Self::MissingEffect { id, channel } => {
                effect_data = Map::from_iter([
                    ("entity".to_owned(), Value::from("effect")),
                    ("id".to_owned(), Value::from(id.as_str())),
                    ("channelId".to_owned(), Value::from(channel.as_str())),
                ]);
                (self, Some(&effect_data))
            }
            Self::WithData { error, data } => (error.as_ref(), Some(data)),
            _ => (self, None),
        };
        let (message, kind, wire) = match cause {
            Self::Daemon(error) => (
                error.message_text(),
                match error.kind() {
                    Kind::InvalidParams => Kind::InvalidValue,
                    kind => kind,
                }
                .as_str(),
                Some(error.data()),
            ),
            Self::MissingEffect { .. } => ("No such effect.", Kind::NotFound.as_str(), None),
            Self::UnknownSerial { message, wire } => {
                (message.as_str(), Kind::NotFound.as_str(), Some(wire.data()))
            }
            local => (
                plain.strip_prefix("myxstream: ").unwrap_or(plain),
                local.local_kind(),
                None,
            ),
        };
        let data = (wire.is_some() || notices.is_some()).then_some(JsonErrorData { wire, notices });
        let error = JsonError {
            message,
            kind,
            data,
        };
        myxstream_ipc::codec::encode_pretty(&JsonEnvelope { error }).ok()
    }

    const fn local_kind(&self) -> &'static str {
        match self {
            Self::UnknownId(_) => "unknown_id",
            Self::Local(_) => "local_error",
            Self::InvalidValue(_) => Kind::InvalidValue.as_str(),
            Self::NotFound(_) | Self::MissingEffect { .. } | Self::UnknownSerial { .. } => {
                Kind::NotFound.as_str()
            }
            Self::RequestTooLarge => "request_too_large",
            Self::Unavailable {
                reason: Reason::InvalidReply | Reason::Incompatible,
                ..
            } => "invalid_reply",
            Self::Unavailable { .. } => "daemon_unavailable",
            Self::Internal(_) | Self::Daemon(_) => "internal",
            Self::WithData { error, .. } => error.local_kind(),
        }
    }

    /// Errors returned while preparing or queuing the request. An IPC
    /// size refusal at this stage is local.
    pub(crate) fn from_send(daemon: Daemon, error: ClientError) -> Self {
        if matches!(&error, ClientError::Rpc(rpc) if request_frame_limit(rpc)) {
            Self::RequestTooLarge
        } else {
            Self::from_client(daemon, error)
        }
    }

    /// Maps connection and reply failures.
    pub(crate) fn from_client(daemon: Daemon, error: ClientError) -> Self {
        match error {
            ClientError::DaemonUnavailable(reason) => Self::Unavailable { daemon, reason },
            ClientError::Rpc(error) => Self::Daemon(error),
            // `ClientError` is non-exhaustive; a future kind is a defect here.
            other => Self::Internal(format!("unexpected client error: {other}")),
        }
    }
}

#[derive(Serialize)]
struct JsonEnvelope<'a> {
    error: JsonError<'a>,
}

#[derive(Serialize)]
struct JsonError<'a> {
    message: &'a str,
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<JsonErrorData<'a>>,
}

/// Wire data members (other than its kind), then CLI notices.
struct JsonErrorData<'a> {
    wire: Option<&'a ErrorData>,
    notices: Option<&'a Map<String, Value>>,
}

impl Serialize for JsonErrorData<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = self.wire.map_or(&[][..], ErrorData::members);
        let mut map =
            serializer.serialize_map(Some(wire.len() + self.notices.map_or(0, Map::len)))?;
        for (name, value) in wire {
            map.serialize_entry(name.as_ref(), value)?;
        }
        if let Some(notices) = self.notices {
            for (name, value) in notices {
                map.serialize_entry(name, value)?;
            }
        }
        map.end()
    }
}

fn request_frame_limit(error: &RpcError) -> bool {
    error.code() == Code::InvalidRequest && error.kind() == Kind::LimitExceeded
}

/// `myxstream: <message>`, then ` (<name>=<value>, …)` for the `data`
/// members other than `kind`, in received order. String members are
/// sanitised and JSON-quoted.
fn render_daemon_error(error: &RpcError) -> String {
    if request_frame_limit(error) {
        // Preserve the plain frame-limit sentence, whether raised here or by the peer.
        return REQUEST_TOO_LARGE.to_owned();
    }
    let mut line = format!("myxstream: {}", sanitise_for_display(error.message_text()));
    let data = error.data();
    let occupied_slot = data.text("state") == Some("virtual_shape_occupied");
    let members: Vec<String> = data
        .members()
        .iter()
        .map(|(name, value)| {
            let shown = match value {
                DataValue::Text(text) => quoted(text),
                DataValue::Int(index)
                    if occupied_slot && matches!(name.as_ref(), "pageIndex" | "column" | "row") =>
                {
                    index.saturating_sub(1).max(0).to_string()
                }
                other => PlainValue::from_daemon_dto(other)
                    .map_or_else(|_| String::new(), |value| value.display()),
            };
            format!("{}={shown}", sanitise_for_display(name))
        })
        .collect();
    if !members.is_empty() {
        line.push_str(" (");
        line.push_str(&members.join(", "));
        line.push(')');
    }
    line
}

fn quoted(value: &str) -> String {
    serde_json::to_string(&sanitise_for_display(value)).unwrap_or_default()
}

#[cfg(test)]
mod tests;
