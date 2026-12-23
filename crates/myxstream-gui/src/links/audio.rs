//! The Audio Desk link.
//!
//! On every (re)connect the worker pipelines `system.hello`,
//! `system.subscribe {mixer, profiles, devices, streams, meters}` and
//! `mixer.snapshot` in one write. Structural
//! notifications that arrive before the snapshot's reply are held by
//! [`Resync`] and replayed after it when newer; `mixer.invalidated`
//! and every gap re-read `mixer.snapshot`, single-flight with one
//! pending re-run. A disconnect is seen at once by the reader;
//! while disconnected the worker tries again every 2 s (`Backoff::GUI`,
//! *frozen*). Nothing is replayed across a reconnect.

use std::future::Future;

use futures::SinkExt as _;
use futures::channel::mpsc;
use iced::Subscription;
use myxstream_core::roots::Roots;
use myxstream_ipc::client::{
    Backoff, ClientError, ConnectOptions, Connection, Endpoint, Event, Events, Generation, Method,
    PendingCall, Reason, Reconnect, Resync, Step, SystemHello, SystemSubscribe,
};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::Topic;
use myxstream_ipc::dto::audio::mixer;
use myxstream_ipc::dto::audio::model::MixerSnapshot;
use myxstream_ipc::dto::audio::notifications::AudioNotification;
use myxstream_ipc::dto::system::{Hello, SubscriptionSet, TopicsParams};
use myxstream_ipc::limits::Channel;
use myxstream_ipc::types::Revision;
use tokio::sync::watch;

use super::LinkSpec;
use super::session::{call_long, settle};

/// The topics the Audio Desk subscribes to, in request order.
pub const TOPICS: [Topic; 5] = [
    Topic::Mixer,
    Topic::Profiles,
    Topic::Devices,
    Topic::Streams,
    Topic::Meters,
];

/// Events the application receives from the audio link, in order.
#[derive(Debug)]
pub enum AudioEvent {
    /// The worker started and makes its first attempt
    /// ("Connecting to the audio daemon…").
    Connecting,
    /// The handshake succeeded on a new connection: a new link generation
    /// and the handle RPCs use. The covering snapshot follows.
    Connected(Generation, Handle),
    /// A `mixer.snapshot` reply: the initial read or a re-read after an
    /// invalidation or a gap. Replace the model with it.
    Snapshot(Box<MixerSnapshot>),
    /// A notification to apply in order: a structural one newer than the
    /// applied snapshot, or a `meter.frame`.
    Notification(Box<AudioNotification>),
    /// Structural state of `topic` may be missing or was
    /// invalidated: the link is re-reading `mixer.snapshot`. Informational.
    ResyncRequired(Topic),
    /// Realtime frames of `topic` were dropped. `meter.frame` frames are
    /// complete, so nothing needs to be done.
    RealtimeDropped(Topic),
    /// The connection could not be made or closed. Keep the last state
    /// and show the not-running text; the link retries in 2 s.
    Disconnected(Reason),
}

/// A cheap handle on one audio connection (it clones an `Arc`). A handle
/// from an older connection fails with `NotRunning`: requests are never
/// queued across a reconnect.
#[derive(Clone, Debug)]
pub struct Handle {
    connection: Connection,
    endpoint: Endpoint,
    generation: Generation,
}

impl Handle {
    /// The link generation this handle belongs to.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Whether this handle's connection is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.connection.close_reason().is_none()
    }

    /// One call of `M` on the link, for `Task::perform`: the future owns
    /// what it needs.
    ///
    /// # Errors
    ///
    /// The future yields the client errors.
    pub fn call<M>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, ClientError>> + Send + 'static
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        // clone: the returned future owns its connection handle.
        let connection = self.connection.clone();
        async move { connection.call::<M>(&params).await }
    }

    /// One call of `M`, on a short-lived extra connection when its client
    /// timeout exceeds 30 s (`store.restoreBackup`).
    ///
    /// # Errors
    ///
    /// The future yields the client errors.
    pub fn call_long<M>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, ClientError>> + Send + 'static
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        // clone: the returned future owns its connection handle.
        let connection = self.connection.clone();
        // clone: and the endpoint an extra connection dials.
        let endpoint = self.endpoint.clone();
        async move { call_long::<M>(&connection, &endpoint, &params).await }
    }
}

/// The Audio Desk link on `roots`' audio socket.
pub fn subscription(roots: &Roots) -> Subscription<AudioEvent> {
    subscription_with(LinkSpec::unmanaged(roots.audio_socket_path()))
}

pub(crate) fn subscription_with(spec: LinkSpec) -> Subscription<AudioEvent> {
    Subscription::run_with(spec, stream)
}

fn stream(spec: &LinkSpec) -> impl futures::Stream<Item = AudioEvent> + use<> {
    // clone: the worker owns its inputs for the subscription's lifetime.
    let spec = spec.clone();
    iced::stream::channel(EVENT_BUFFER, async move |output| {
        let endpoint = Endpoint::new(spec.path, Channel::Audiod);
        run(endpoint, Backoff::GUI, spec.shutdown, output).await;
    })
}

/// Events buffered between the worker and iced. A full buffer makes the
/// worker wait; the connection's own bounded channel then signals loss as
/// a gap, which re-snapshots.
const EVENT_BUFFER: usize = 128;

/// The link worker: connects to `endpoint`, runs each session and retries
/// after `backoff` while disconnected, until `shutdown` turns true or the
/// receiver of `output` goes away.
pub async fn run(
    endpoint: Endpoint,
    backoff: Backoff,
    mut shutdown: watch::Receiver<bool>,
    mut output: mpsc::Sender<AudioEvent>,
) {
    let mut reconnect = Reconnect::new(backoff);
    if output.send(AudioEvent::Connecting).await.is_err() {
        return;
    }
    loop {
        if *shutdown.borrow() {
            return;
        }
        let ended = match Connection::connect::<AudioNotification>(
            &endpoint,
            ConnectOptions::standard().with_error_reply_logging(),
        )
        .await
        {
            Ok((connection, events)) => {
                tracing::info!("audio link connected");
                let session = Session {
                    // clone: the session's handles share the connection.
                    endpoint: endpoint.clone(),
                    connection,
                    events,
                    resync: Resync::new(),
                    snapshot: None,
                };
                session
                    .run(&mut reconnect, &mut shutdown, &mut output)
                    .await
            }
            Err(error) => Ended::Closed(error.reason().unwrap_or(Reason::NotRunning)),
        };
        match ended {
            Ended::Stop => return,
            Ended::Closed(reason) => {
                tracing::info!(%reason, "audio link disconnected");
                if output.send(AudioEvent::Disconnected(reason)).await.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            again = reconnect.wait() => if !again { return },
            () = stopped(&mut shutdown) => return,
        }
    }
}

/// Resolves when `shutdown` turns true; never when its sender is gone.
pub(crate) async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow_and_update() {
            return;
        }
        if shutdown.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// How a session ended.
pub(crate) enum Ended {
    /// The connection closed or failed with this reason: retry.
    Closed(Reason),
    /// Shutdown or the application went away: stop the worker.
    Stop,
}

/// What a client error means for the session: the reason it ends with. A
/// protocol-level failure (a daemon error on a call that cannot fail, a
/// timeout) closes the connection first, so a handle the application holds
/// fails at once.
pub(crate) fn fail(connection: &Connection, error: &ClientError) -> Ended {
    if let Some(reason) = error.reason() {
        if reason == Reason::Timeout {
            let _closed = connection.reject_reply();
        }
        Ended::Closed(reason)
    } else {
        let _closed = connection.reject_reply();
        Ended::Closed(Reason::InvalidReply)
    }
}

/// The audio link's one covering snapshot: `mixer.snapshot`
/// covers `mixer`, `profiles`, `devices` and `streams`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Mixer;

struct Session {
    endpoint: Endpoint,
    connection: Connection,
    events: Events<AudioNotification>,
    resync: Resync<Mixer, AudioNotification>,
    snapshot: Option<PendingCall<MixerSnapshot>>,
}

impl Session {
    async fn run(
        mut self,
        reconnect: &mut Reconnect,
        shutdown: &mut watch::Receiver<bool>,
        output: &mut mpsc::Sender<AudioEvent>,
    ) -> Ended {
        let generation = match self.handshake(reconnect).await {
            Ok(generation) => generation,
            Err(ended) => return ended,
        };
        let handle = Handle {
            // clone: the application's handle shares this connection.
            connection: self.connection.clone(),
            // clone: and dials the same socket for long operations.
            endpoint: self.endpoint.clone(),
            generation,
        };
        if output
            .send(AudioEvent::Connected(generation, handle))
            .await
            .is_err()
        {
            return Ended::Stop;
        }
        loop {
            let step = tokio::select! {
                () = stopped(shutdown) => {
                    let _closed = self.connection.reject_reply();
                    return Ended::Stop;
                }
                event = self.events.recv() => self.on_event(event, output).await,
                reply = settle(&mut self.snapshot) => {
                    self.snapshot = None;
                    self.on_snapshot(reply, output).await
                }
            };
            if let Err(ended) = step {
                return ended;
            }
        }
    }

    /// Pipelines hello, subscribe and the snapshot in one write, then checks
    /// hello and the subscription.
    async fn handshake(&mut self, reconnect: &mut Reconnect) -> Result<Generation, Ended> {
        let topics = TopicsParams::new(TOPICS).map_err(|_| Ended::Closed(Reason::InvalidReply))?;
        let connection = &self.connection;
        let hello = connection
            .send::<SystemHello<Hello>>(&NoParams {})
            .await
            .map_err(|error| fail(connection, &error))?;
        let subscribed = connection
            .send::<SystemSubscribe<TopicsParams<Topic>, SubscriptionSet>>(&topics)
            .await
            .map_err(|error| fail(connection, &error))?;
        // The first request of a fresh `Resync` always sends.
        let _first = self.resync.request(Mixer);
        self.snapshot = Some(
            connection
                .send::<mixer::Snapshot>(&NoParams {})
                .await
                .map_err(|error| fail(connection, &error))?,
        );
        let hello = hello.await.map_err(|error| fail(connection, &error))?;
        connection
            .verify_hello(&hello)
            .map_err(|_| Ended::Closed(Reason::Incompatible))?;
        let _set = subscribed.await.map_err(|error| fail(connection, &error))?;
        Ok(reconnect.established())
    }

    async fn on_event(
        &mut self,
        event: Option<Event<AudioNotification>>,
        output: &mut mpsc::Sender<AudioEvent>,
    ) -> Result<(), Ended> {
        match event {
            Some(Event::Notification { item, frame_bytes }) => match structural_revision(&item) {
                Class::Realtime => emit_latest(output, AudioEvent::Notification(Box::new(item))),
                Class::NotSubscribed => Ok(()),
                Class::Structural(revision) => {
                    let step = self
                        .resync
                        .notification(&Mixer, revision, frame_bytes, item);
                    self.on_step(step, output).await
                }
            },
            Some(Event::ResyncRequired(topic)) => {
                if TOPICS.contains(&topic) && topic != Topic::Meters {
                    self.resnapshot().await?;
                }
                emit(output, AudioEvent::ResyncRequired(topic)).await
            }
            Some(Event::RealtimeDropped(topic)) => {
                emit(output, AudioEvent::RealtimeDropped(topic)).await
            }
            // audiod owns no sessions.
            Some(Event::OwnedSessionLost) => Ok(()),
            Some(Event::Closed(reason)) => Err(Ended::Closed(reason)),
            None => Err(Ended::Closed(
                self.connection.close_reason().unwrap_or(Reason::WentAway),
            )),
        }
    }

    async fn on_step(
        &mut self,
        step: Step<AudioNotification>,
        output: &mut mpsc::Sender<AudioEvent>,
    ) -> Result<(), Ended> {
        match step {
            Step::Apply(item) => self.apply(item, output).await,
            // Rule 1a: the reply replays it; rule 2: already included; the
            // snapshot is re-sent after its reply on overflow.
            Step::Buffered | Step::Stale | Step::Ignored | Step::Overflowed => Ok(()),
            Step::Resnapshot => self.send_snapshot().await,
        }
    }

    /// Applies one admitted structural notification: an invalidation
    /// re-reads the snapshot (rule 4d), anything else goes to the model.
    async fn apply(
        &mut self,
        item: AudioNotification,
        output: &mut mpsc::Sender<AudioEvent>,
    ) -> Result<(), Ended> {
        if matches!(item, AudioNotification::MixerInvalidated(_)) {
            self.resnapshot().await?;
            emit(output, AudioEvent::ResyncRequired(Topic::Mixer)).await
        } else {
            emit(output, AudioEvent::Notification(Box::new(item))).await
        }
    }

    async fn on_snapshot(
        &mut self,
        reply: Result<MixerSnapshot, ClientError>,
        output: &mut mpsc::Sender<AudioEvent>,
    ) -> Result<(), Ended> {
        // `mixer.snapshot` has no error case: any failure ends the session
        // and the reconnect re-reads everything.
        let snapshot = reply.map_err(|error| fail(&self.connection, &error))?;
        let applied = self.resync.snapshot(Mixer, snapshot.revision);
        emit(output, AudioEvent::Snapshot(Box::new(snapshot))).await?;
        // Invalidations held while the snapshot was in flight but newer
        // than it ask for one read together: requesting per item would
        // queue a re-run for reads sent after every one of them arrived.
        let mut invalidated = false;
        for item in applied.replay {
            if matches!(item, AudioNotification::MixerInvalidated(_)) {
                invalidated = true;
            } else {
                emit(output, AudioEvent::Notification(Box::new(item))).await?;
            }
        }
        if applied.resend {
            // The slot already waits for this request (rule 1a).
            self.send_snapshot().await?;
        } else if invalidated {
            self.resnapshot().await?;
        }
        if invalidated {
            emit(output, AudioEvent::ResyncRequired(Topic::Mixer)).await?;
        }
        Ok(())
    }

    /// A gap or an invalidation: send `mixer.snapshot` unless one is in
    /// flight, in which case exactly one more follows it (single-flight).
    async fn resnapshot(&mut self) -> Result<(), Ended> {
        if self.resync.request(Mixer) {
            self.send_snapshot().await
        } else {
            Ok(())
        }
    }

    async fn send_snapshot(&mut self) -> Result<(), Ended> {
        let call = self
            .connection
            .send::<mixer::Snapshot>(&NoParams {})
            .await
            .map_err(|error| fail(&self.connection, &error))?;
        self.snapshot = Some(call);
        Ok(())
    }
}

/// Offers a `meter.frame` without waiting: frames are complete and
/// latest-value, so when the application has
/// not drained the buffer this one is dropped and the next supersedes it;
/// the link never stalls structural traffic behind meters. `Stop` when the
/// application went away.
pub(super) fn emit_latest(
    output: &mut mpsc::Sender<AudioEvent>,
    event: AudioEvent,
) -> Result<(), Ended> {
    match output.try_send(event) {
        Ok(()) => Ok(()),
        Err(error) if error.is_full() => {
            tracing::trace!("meter frame dropped: the application is behind");
            Ok(())
        }
        Err(_) => Err(Ended::Stop),
    }
}

/// Sends `event` to the application; `Stop` when it went away.
async fn emit(output: &mut mpsc::Sender<AudioEvent>, event: AudioEvent) -> Result<(), Ended> {
    output.send(event).await.map_err(|_| Ended::Stop)
}

/// How a notification is handled.
enum Class {
    /// Structural, with its stream revision.
    Structural(Revision),
    /// `meter.frame`: latest-value, straight to the meter slot.
    Realtime,
    /// A topic this link does not subscribe to.
    NotSubscribed,
}

fn structural_revision(item: &AudioNotification) -> Class {
    use AudioNotification as N;
    Class::Structural(match item {
        N::MixerInvalidated(value) => value.revision,
        N::ChannelChanged(value) => value.revision,
        N::ChannelRemoved(value) | N::MixRemoved(value) => value.revision,
        N::MixChanged(value) => value.revision,
        N::RouteChanged(value) => value.revision,
        N::RouteRemoved(value) => value.revision,
        N::SettingsChanged(value) => value.revision,
        N::StoreChanged(value) => value.revision,
        N::ProfileListChanged(value) => value.revision,
        N::DeviceOutputChanged(value) => value.revision,
        N::DeviceOutputRemoved(value)
        | N::DeviceInputRemoved(value)
        | N::DeviceHiddenRemoved(value) => value.revision,
        N::DeviceInputChanged(value) => value.revision,
        N::DeviceHiddenChanged(value) => value.revision,
        N::StreamChanged(value) => value.revision,
        N::StreamRemoved(value) => value.revision,
        N::MeterFrame(_) | N::MeterScope(_) => return Class::Realtime,
        N::ControlChanged(_)
        | N::ControlRemoved(_)
        | N::ControlInvalidated(_)
        | N::MeterLevels(_)
        | N::MeterSelected(_) => return Class::NotSubscribed,
    })
}
