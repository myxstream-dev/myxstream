//! The async client of the control thread.
//!
//! [`Control`] is the seam the backend uses; [`ControlHandle`] implements it
//! over any [`RequestTx`] (the binding's `pipewire::channel` sender in the
//! product, a plain channel in tests). Every wait is bounded: the thread's own
//! bound plus a margin, so a dead thread can never hang a caller.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use myxstream_mixer::backend::{BackendEventSink, SinkLatency};
use myxstream_mixer::gain::StereoGain;
use tokio::sync::oneshot;

use super::mirror::Mirror;
use super::request::{
    ControlError, Inspect, MetadataWrite, NodeTarget, QUERY_BOUND, REGISTRATION_BOUND, Reply,
    Request,
};

/// Added to the thread's own bound before the caller gives up on a reply.
const REPLY_MARGIN: Duration = Duration::from_secs(1);
/// Mirror reads answer at once; this only guards a stalled thread.
const INSPECT_BOUND: Duration = Duration::from_secs(5);

/// Reads served by the control thread: mirror queries and latency reports.
/// Cloneable and `&self`, so readers run while the mutation task holds the
/// backend.
#[async_trait]
pub(crate) trait MirrorRead: Clone + Send + Sync + Debug + 'static {
    /// Read the registry mirror on the control thread.
    async fn inspect<R, F>(&self, read: F) -> Result<R, ControlError>
    where
        R: Send + 'static,
        F: FnOnce(&Mirror) -> R + Send + 'static;
    /// Reported sink latencies.
    async fn latency(&self, names: BTreeSet<String>) -> Result<Vec<SinkLatency>, ControlError>;
    /// A managed channel sink's settled external level.
    async fn channel_sink_gain(&self, name: String) -> Result<Option<StereoGain>, ControlError>;
}

/// The control-plane operations the backend needs.
#[async_trait]
pub(crate) trait Control: Send + Sync + Debug {
    /// The read handle of this control plane.
    type Reader: MirrorRead;
    /// A read handle; valid before `connect` (it then answers `Disconnected`).
    fn reader(&self) -> Self::Reader;
    /// Start the control thread and wait until the registry mirror is complete.
    async fn connect(&mut self, events: Arc<dyn BackendEventSink>) -> Result<(), ControlError>;
    /// Stop the control thread (idempotent).
    async fn disconnect(&mut self);
    /// `SetStreamGain` with the amplitudes already computed.
    async fn stream_gain(
        &self,
        target: NodeTarget,
        gain: StereoGain,
        settle: bool,
    ) -> Result<(), ControlError>;
    /// `SetFilterControls`.
    async fn filter_controls(
        &self,
        target: NodeTarget,
        controls: Vec<(String, f64)>,
    ) -> Result<(), ControlError>;
    /// Writes to the `default` metadata.
    async fn write_metadata(&self, write: MetadataWrite) -> Result<(), ControlError>;
}

/// Delivers requests to the control thread without blocking.
pub(crate) trait RequestTx: Send + Sync + Debug {
    /// Queue `request`; it is handed back when the thread is gone.
    fn send(&self, request: Request) -> Result<(), Request>;
}

/// The client of a control thread over a request channel. Cloning it
/// clones the channel's sender.
#[derive(Clone, Debug)]
pub(crate) struct ControlHandle<T: RequestTx> {
    tx: T,
}

impl<T: RequestTx> ControlHandle<T> {
    pub(crate) fn new(tx: T) -> Self {
        Self { tx }
    }

    /// Send a request built around a fresh reply channel and await the answer.
    async fn call<R>(
        &self,
        bound: Duration,
        build: impl FnOnce(Reply<R>) -> Request,
    ) -> Result<R, ControlError> {
        let (reply, answer) = oneshot::channel();
        if let Err(request) = self.tx.send(build(reply)) {
            request.fail(&ControlError::Disconnected);
            return Err(ControlError::Disconnected);
        }
        let wait = bound + REPLY_MARGIN;
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_closed)) => Err(ControlError::Disconnected),
            Err(_elapsed) => Err(ControlError::Timeout(wait.as_millis())),
        }
    }

    async fn read<R, F>(&self, read: F) -> Result<R, ControlError>
    where
        R: Send + 'static,
        F: FnOnce(&Mirror) -> R + Send + 'static,
    {
        self.call(INSPECT_BOUND, |reply: Reply<R>| {
            Request::Inspect(Inspect(Box::new(move |mirror| {
                let _ignored = reply.send(Ok(read(mirror)));
            })))
        })
        .await
    }

    pub(crate) async fn stream_gain(
        &self,
        target: NodeTarget,
        gain: StereoGain,
        settle: bool,
    ) -> Result<(), ControlError> {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "PipeWire channel volumes are 32-bit floats; gains are at most 6.25"
        )]
        let (left, right) = (gain.left as f32, gain.right as f32);
        self.call(REGISTRATION_BOUND, |reply| Request::StreamGain {
            target,
            left,
            right,
            settle,
            reply,
        })
        .await
    }

    pub(crate) async fn filter_controls(
        &self,
        target: NodeTarget,
        controls: Vec<(String, f64)>,
    ) -> Result<(), ControlError> {
        self.call(REGISTRATION_BOUND, |reply| Request::Controls {
            target,
            controls,
            reply,
        })
        .await
    }

    pub(crate) async fn write_metadata(&self, write: MetadataWrite) -> Result<(), ControlError> {
        self.call(QUERY_BOUND, |reply| Request::Metadata { write, reply })
            .await
    }

    /// Ask the thread to leave its loop; never waits.
    pub(crate) fn shutdown(&self) {
        let _ignored = self.tx.send(Request::Shutdown);
    }
}

#[async_trait]
impl<T: RequestTx + Clone + 'static> MirrorRead for ControlHandle<T> {
    async fn inspect<R, F>(&self, read: F) -> Result<R, ControlError>
    where
        R: Send + 'static,
        F: FnOnce(&Mirror) -> R + Send + 'static,
    {
        self.read(read).await
    }

    async fn latency(&self, names: BTreeSet<String>) -> Result<Vec<SinkLatency>, ControlError> {
        self.call(QUERY_BOUND, |reply| Request::Latency { names, reply })
            .await
    }

    async fn channel_sink_gain(&self, name: String) -> Result<Option<StereoGain>, ControlError> {
        self.call(INSPECT_BOUND, |reply| Request::ChannelSinkGain {
            name,
            reply,
        })
        .await
    }
}
