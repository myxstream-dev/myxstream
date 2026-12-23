//! Commands the async side sends to the `PipeWire` control thread.
//!
//! Each command carries a `oneshot` reply. The control thread completes it
//! without blocking: sending on a `oneshot` never waits.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use myxstream_mixer::backend::SinkLatency;
use myxstream_mixer::gain::StereoGain;
use tokio::sync::oneshot;

use super::mirror::Mirror;

/// How long a node may take to register before a write fails: the 40
/// attempts 50 ms apart.
pub(crate) const REGISTRATION_BOUND: Duration = Duration::from_secs(2);
/// The pause before a rejected or unverified write is retried.
pub(crate) const RETRY_INTERVAL: Duration = Duration::from_millis(50);
/// Metadata writes and latency reads: the `pw-metadata`/`pw-dump` bound.
pub(crate) const QUERY_BOUND: Duration = Duration::from_secs(5);
/// How long after a settled gain write a diverging `Props` event (a
/// `WirePlumber` stream restore) triggers the one re-write.
pub(crate) const SETTLE_WINDOW: Duration = Duration::from_secs(1);
/// The initial registry burst must complete within this bound, or the
/// connection is treated as unavailable.
pub(crate) const CONNECT_BOUND: Duration = Duration::from_secs(5);

/// A control-plane failure. The backend maps it to `myxstream_mixer::Error`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum ControlError {
    #[error("PipeWire did not register managed stream {name}")]
    NotRegistered { name: String },
    /// A write kept failing until the bound.
    #[error("PipeWire rejected a write to {name}: {message}")]
    Rejected { name: String, message: String },
    /// A control did not read back within 1e-4.
    #[error("filter control {control} on {name} did not verify")]
    Unverified { name: String, control: String },
    #[error("invalid filter control: {0}")]
    InvalidControl(String),
    /// The metadata object a write needs is absent.
    #[error("PipeWire metadata {0} is not available")]
    NoMetadata(&'static str),
    /// The graph did not answer within the operation's bound.
    #[error("PipeWire did not answer within {0} ms")]
    Timeout(u128),
    /// The core connection could not be made (exit 6).
    #[error("PipeWire core connection unavailable: {0}")]
    Unavailable(String),
    /// The control thread is not running (stopped, or the core was lost).
    #[error("PipeWire control thread is not running")]
    Disconnected,
}

pub(crate) type Reply<T> = oneshot::Sender<Result<T, ControlError>>;

/// A read of the registry mirror, run on the control thread. The closure
/// sends its own answer, so any query shape is one variant.
pub(crate) struct Inspect(pub Box<dyn FnOnce(&Mirror) + Send>);

impl fmt::Debug for Inspect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Inspect(..)")
    }
}

/// The node a write targets: a name, owned by `pid` when one is given.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NodeTarget {
    pub name: String,
    pub pid: Option<u32>,
}

/// One `default` metadata write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MetadataWrite {
    /// `WriteDefaultSink`: `default.audio.sink = {"name": …}` (`Spa:String:JSON`).
    DefaultSink(String),
    /// `MoveStream`: the stream's `target.object` = the sink name, untyped.
    MoveStream { node: u32, sink: String },
    /// `ReleaseStream`: delete the stream's `target.object` (the
    /// key is deleted, not listed).
    ReleaseStream { node: u32 },
}

/// One command for the control thread.
#[derive(Debug)]
pub(crate) enum Request {
    Inspect(Inspect),
    /// `SetStreamGain`, with the amplitudes already computed.
    StreamGain {
        target: NodeTarget,
        left: f32,
        right: f32,
        settle: bool,
        reply: Reply<()>,
    },
    /// `SetFilterControls`.
    Controls {
        target: NodeTarget,
        controls: Vec<(String, f64)>,
        reply: Reply<()>,
    },
    /// Writes to the `default` metadata.
    Metadata {
        write: MetadataWrite,
        reply: Reply<()>,
    },
    /// Reported sink latencies.
    Latency {
        names: BTreeSet<String>,
        reply: Reply<Vec<SinkLatency>>,
    },
    /// The settled external level of a managed Input Channel
    /// sink; `None` while a model-owned write or restore guard is unsettled.
    ChannelSinkGain {
        name: String,
        reply: Reply<Option<StereoGain>>,
    },
    /// Leave the loop.
    Shutdown,
}

impl Request {
    /// Answer the request with `error` (used when it cannot be served).
    pub(crate) fn fail(self, error: &ControlError) {
        // A dropped receiver means the caller stopped waiting; nothing to do.
        match self {
            Self::Inspect(_) | Self::Shutdown => {}
            Self::StreamGain { reply, .. }
            | Self::Controls { reply, .. }
            | Self::Metadata { reply, .. } => {
                // clone: every waiting request receives its own copy of the error.
                let _ignored = reply.send(Err(error.clone()));
            }
            Self::Latency { reply, .. } => {
                // clone: every waiting request receives its own copy of the error.
                let _ignored = reply.send(Err(error.clone()));
            }
            Self::ChannelSinkGain { reply, .. } => {
                // clone: every waiting request receives its own copy of the error.
                let _ignored = reply.send(Err(error.clone()));
            }
        }
    }
}

/// The JSON object `{"name": name}`: ASCII-only, a space after the colon.
pub(crate) fn default_sink_json(name: &str) -> String {
    format!("{{\"name\": {}}}", crate::text::json_quote(name))
}

#[cfg(test)]
#[path = "tests/request.rs"]
mod tests;
