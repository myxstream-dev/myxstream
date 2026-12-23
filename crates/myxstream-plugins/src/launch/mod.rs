//! Native SDK launch inputs and TCP registration, reusing the session codec.

mod node;
#[cfg(test)]
mod tests;

pub use crate::protocol::outbound::RegistrationPlatform;
pub use node::NodeRuntime;

use std::io;
use std::time::Duration;

use myxstream_actions::manifest::Manifest;
use myxstream_core::secret::Secret;
use myxstream_core::values::Id;
use myxstream_ipc::codec::Value;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use crate::protocol::inbound::{Inbound, InspectorInbound};
use crate::protocol::ws::{FrameDecoder, HandshakeReader, WsEvent, encode_close_echo, encode_pong};
use crate::session::{self, SessionEnd, SessionSink, Upgraded};
use crate::tokens::{self, EntropyUnavailable};

/// The injectable process-spawn edge for installed plugins.
pub trait ProcessSpawn: Send + Sync {
    /// Spawns the already configured child. The command contains the secret
    /// registration value and must stay out of diagnostics.
    ///
    /// # Errors
    /// Returns the underlying spawn failure.
    fn spawn(&self, command: &mut Command) -> io::Result<Child>;

    /// The daemon's Node.js search path. Synthetic spawners can leave it absent.
    fn node_path(&self) -> Option<std::ffi::OsString> {
        None
    }

    /// Allows startup to inspect and stop verified groups left by this
    /// launcher. A synthetic spawn edge has no authority over the host.
    fn reaps_orphans(&self) -> bool {
        false
    }
}

/// Production implementation of the direct process-spawn edge.
#[derive(Debug)]
pub struct SystemProcessSpawn;

impl ProcessSpawn for SystemProcessSpawn {
    fn spawn(&self, command: &mut Command) -> io::Result<Child> {
        command.spawn()
    }

    fn node_path(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("PATH")
    }

    fn reaps_orphans(&self) -> bool {
        true
    }
}

/// Mints a per-launch registration value.
///
/// # Errors
/// The system random source was unavailable.
pub fn registration_value() -> Result<Secret<String>, EntropyUnavailable> {
    let mut bytes = [0; 16];
    tokens::fill(&mut bytes)?;
    Ok(Secret::new(hex::encode_upper(bytes)))
}

/// Projects the action description used by the native host.
///
/// # Errors
/// The manifest has invalid types or action declarations.
pub fn native_action_manifest(document: Value) -> io::Result<Manifest> {
    decode_native_action_manifest(serde_json::to_value(document)?)
}

pub(crate) fn decode_native_action_manifest(mut value: serde_json::Value) -> io::Result<Manifest> {
    use crate::package::manifest::Member;

    if let Some(root) = value.as_object_mut() {
        root.remove(Member::PluginExtension.key());
        for name in [Member::PluginName, Member::Author, Member::Version] {
            display_numeric(root, name.key());
        }
    }
    if let Some(actions) = value
        .get_mut(Member::Actions.key())
        .and_then(serde_json::Value::as_array_mut)
    {
        for action in actions {
            if let Some(object) = action.as_object_mut() {
                object.remove(Member::ActionExtension.key());
                object.remove(Member::KeyLogic.key());
                display_numeric(object, Member::ActionName.key());
            }
            let Some(icon) = Member::ActionIcon
                .get(action)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            let Some(states) = action
                .get_mut(Member::States.key())
                .and_then(serde_json::Value::as_array_mut)
            else {
                continue;
            };
            for state in states
                .iter_mut()
                .filter_map(serde_json::Value::as_object_mut)
            {
                if state
                    .get(Member::StateImage.key())
                    .is_none_or(|image| image.as_str() == Some("actionDefaultImage"))
                {
                    state.insert(
                        Member::StateImage.key().to_owned(),
                        serde_json::Value::String(icon.clone()), // clone: each state's image owns its path.
                    );
                }
            }
        }
    }
    let manifest: Manifest = serde_json::from_value(value)?;
    manifest.validate().map_err(io::Error::other)?;
    Ok(manifest)
}

fn display_numeric(object: &mut serde_json::Map<String, serde_json::Value>, name: &str) {
    if let Some(value @ serde_json::Value::Number(_)) = object.get_mut(name) {
        *value = serde_json::Value::String(value.to_string());
    }
}

/// A WebSocket that supplied a well-formed SDK registration. The listener
/// must redeem its value exactly once before starting a session.
pub struct NativeRegistration<S> {
    stream: S,
    page: bool,
    value: Secret<String>,
    decoder: FrameDecoder,
    received: Vec<WsEvent>,
}

impl<S> std::fmt::Debug for NativeRegistration<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeRegistration")
            .finish_non_exhaustive()
    }
}

impl<S> NativeRegistration<S>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    /// Upgrades the stream and reads its first message within the
    /// registration deadline, measured from TCP accept.
    pub async fn accept(stream: S, accepted: Instant) -> Option<Self> {
        timeout_at(
            accepted.checked_add(Duration::from_secs(10))?,
            negotiate(stream),
        )
        .await
        .ok()
        .flatten()
    }

    /// The credential to match against an outstanding launch.
    #[must_use]
    pub const fn value(&self) -> &Secret<String> {
        &self.value
    }

    /// Whether the first frame was a page registration.
    #[must_use]
    pub const fn is_page(&self) -> bool {
        self.page
    }

    /// Takes the transport and initial frames of a redeemed page ticket.
    #[must_use]
    pub fn into_page(self) -> Option<InspectorSocket<S>> {
        self.page.then(|| InspectorSocket {
            stream: self.stream,
            decoder: self.decoder,
            received: self.received.into(),
        })
    }

    /// Attaches a redeemed connection to the SDK session.
    /// Preserves frames and partial messages read with the registration.
    #[must_use]
    pub fn attach(
        self,
        installation: Id,
        package: myxstream_core::values::PackageId,
        sink: SessionSink,
        sdk_log: mpsc::Sender<String>,
    ) -> NativeSession {
        let (reader, writer) = tokio::io::split(self.stream);
        let spawned = session::spawn_upgraded(
            installation,
            self.value,
            Box::pin(reader),
            Box::pin(writer),
            sink,
            Upgraded {
                package: Some(package),
                decoder: self.decoder,
                received: self.received,
                sdk_log,
            },
        );
        NativeSession {
            handle: spawned.handle,
            task: spawned.task,
        }
    }
}

async fn negotiate<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
) -> Option<NativeRegistration<S>> {
    let mut buffer = [0; 8192];
    let mut handshake = HandshakeReader::default();
    let mut data = loop {
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        if let Some(accepted) = handshake.push(buffer.get(..read)?).ok()? {
            stream.write_all(&accepted.response).await.ok()?;
            break accepted.remaining;
        }
    };
    let mut decoder = FrameDecoder::registration();
    loop {
        let mut events = Vec::new();
        decoder.decode(&data, &mut events);
        if !events.is_empty() {
            let received = events.split_off(1);
            let text = match events.pop()? {
                WsEvent::Text(text) => text,
                WsEvent::Close(echo) => {
                    stream.write_all(&encode_close_echo(&echo)).await.ok()?;
                    return None;
                }
                WsEvent::Dropped(_) | WsEvent::End(_) => return None,
            };
            let message = crate::protocol::json::parse_message(&text).ok()?;
            if !matches!(&message, myxstream_ipc::codec::Value::Object(members) if members.len() == 2)
            {
                return None;
            }
            let (page, value) = match Inbound::decode(&message) {
                Ok(Inbound::RegisterPlugin { uuid }) => (false, uuid),
                _ => match InspectorInbound::decode(&message).ok()? {
                    InspectorInbound::Register { uuid } => (true, Secret::new(uuid)),
                    _ => return None,
                },
            };
            let mut frames = vec![WsEvent::Text(text)];
            frames.extend(received);
            return Some(NativeRegistration {
                stream,
                page,
                value,
                decoder,
                received: frames,
            });
        }
        if let Some(pong) = decoder.take_pong() {
            stream.write_all(&encode_pong(&pong)).await.ok()?;
        }
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        data.clear();
        data.extend_from_slice(buffer.get(..read)?);
    }
}

/// One registered page transport. Uses the same framing as the plugin socket.
pub struct InspectorSocket<S> {
    stream: S,
    decoder: FrameDecoder,
    received: std::collections::VecDeque<WsEvent>,
}

impl<S> std::fmt::Debug for InspectorSocket<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InspectorSocket")
            .finish_non_exhaustive()
    }
}

/// What a page socket received. Control writes are separate from reads so
/// the reader can also wait for outbound settings or retirement.
pub enum InspectorSocketEvent {
    /// A complete text frame.
    Text(String),
    /// A frame dropped by the WebSocket decoder.
    Dropped,
    /// A pong or close reply to write, and whether it is the final frame.
    Control(Vec<u8>, bool),
}

impl std::fmt::Debug for InspectorSocketEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => formatter.debug_tuple("Text").field(&text.len()).finish(),
            Self::Dropped => formatter.write_str("Dropped"),
            Self::Control(_, close) => formatter
                .debug_struct("Control")
                .field("close", close)
                .finish(),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> InspectorSocket<S> {
    /// Reads the next page message or control reply. Cancellation safe.
    pub async fn receive(&mut self) -> Option<InspectorSocketEvent> {
        loop {
            if let Some(event) = self.received.pop_front() {
                match event {
                    WsEvent::Text(text) => return Some(InspectorSocketEvent::Text(text)),
                    WsEvent::Close(echo) => {
                        return Some(InspectorSocketEvent::Control(
                            encode_close_echo(&echo),
                            true,
                        ));
                    }
                    WsEvent::End(_) => return None,
                    WsEvent::Dropped(_) => return Some(InspectorSocketEvent::Dropped),
                }
            }
            if let Some(pong) = self.decoder.take_pong() {
                return Some(InspectorSocketEvent::Control(encode_pong(&pong), false));
            }
            let mut buffer = [0; 8192];
            let read = self.stream.read(&mut buffer).await.ok()?;
            if read == 0 {
                return None;
            }
            let mut events = Vec::new();
            self.decoder.decode(buffer.get(..read)?, &mut events);
            self.received.extend(events);
        }
    }

    /// Writes a bounded text frame.
    ///
    /// # Errors
    /// Returns encoding and socket failures.
    pub async fn send(&mut self, text: &str) -> io::Result<()> {
        let bytes = crate::protocol::ws::encode_text(text).map_err(io::Error::other)?;
        self.control(&bytes).await
    }

    /// Writes an encoded control frame.
    ///
    /// # Errors
    /// Returns socket errors or a five second write timeout.
    pub async fn control(&mut self, bytes: &[u8]) -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(5), self.stream.write_all(bytes)).await?
    }
}

/// Owner of one registered TCP session.
#[derive(Debug)]
pub struct NativeSession {
    handle: session::SessionHandle,
    task: tokio::task::JoinHandle<SessionEnd>,
}

impl NativeSession {
    /// Sends close code 1000 and waits at most one send bound for the socket
    /// to close. Aborts a stalled writer before returning.
    pub async fn stop(mut self) {
        self.handle.close();
        if tokio::time::timeout(session::SEND_TIMEOUT, &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _ = (&mut self.task).await;
        }
    }

    /// Waits for the session to finish. Call once. Cancel-safe while pending.
    pub async fn ended(&mut self) -> Option<SessionEnd> {
        (&mut self.task).await.ok()
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod impl_tests;
