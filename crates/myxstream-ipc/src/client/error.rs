//! The client error model.

use std::fmt;

use crate::error::RpcError;

/// Why a daemon is unavailable to a client. The set is closed.
///
/// The CLI maps `NotRunning`, `WentAway` and `Timeout` to exit 3 and
/// `InvalidReply` and `Incompatible` to exit 1 with fixed
/// texts; other clients surface them per their profile.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Reason {
    /// The socket is absent or refused, or the 2 s connect timeout expired
    /// Also every request issued while disconnected.
    NotRunning,
    /// The connection closed under a call: EOF, reset or a failed write,
    /// or a reply over the client's `maxFrameBytes`.
    WentAway,
    /// The call's client timeout expired. The connection stays
    /// open and a late reply is discarded.
    Timeout,
    /// A frame that is not a valid reply or notification, or a reply that
    /// does not decode into its DTO. The connection is closed.
    InvalidReply,
    /// `system.hello` reported a `protocol` other than 1.
    Incompatible,
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotRunning => "not running",
            Self::WentAway => "went away",
            Self::Timeout => "timed out",
            Self::InvalidReply => "invalid reply",
            Self::Incompatible => "incompatible protocol",
        })
    }
}

/// The only two error kinds a `myxstream-ipc` client returns.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// The daemon cannot answer this call.
    #[error("daemon unavailable: {0}")]
    DaemonUnavailable(Reason),
    /// The daemon's error object, or one of three errors raised locally
    /// before anything is sent:
    /// - `-32600 limit_exceeded`: the request exceeds the daemon's
    ///   `maxRequestBytes`;
    /// - `-32600 invalid_request`: the method name breaks the grammar,
    ///   as the daemon would answer;
    /// - `-32603 internal`: the params cannot be encoded (a client bug,
    ///   logged at `error`).
    ///
    /// A daemon `message` is daemon text: sanitise it before display
    /// ([`super::sanitise_for_display`]).
    #[error("daemon error: {0}")]
    Rpc(RpcError),
}

impl ClientError {
    /// The unavailability reason, if this is `DaemonUnavailable`.
    #[must_use]
    pub const fn reason(&self) -> Option<Reason> {
        match self {
            Self::DaemonUnavailable(reason) => Some(*reason),
            Self::Rpc(_) => None,
        }
    }
}

impl From<Reason> for ClientError {
    fn from(reason: Reason) -> Self {
        Self::DaemonUnavailable(reason)
    }
}
