//! Omarchy desktop adapter.
//!
//! Every Hyprland name, path and wire parser lives here. The `system`
//! constructor is reserved for deckd's binary entry point; tests provide
//! explicit paths and socketpairs.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions_builtin::host::DesktopSnapshot;
use myxstream_deck_model::context::DesktopContext;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use crate::desktop::{ClockPair, DesktopIntegration, DesktopSnapshotNeeds, DesktopSourceError};
use crate::omarchy_snapshot::OmarchySnapshot;

const MAX_REPLY: usize = 256 * 1024;
const QUERY_TIMEOUT: Duration = Duration::from_secs(1);

/// Resolved desktop endpoints. Construction opens no socket.
#[derive(Clone, Debug)]
pub struct OmarchyDesktop {
    request_socket: Option<PathBuf>,
    event_socket: Option<PathBuf>,
    event_reader: std::sync::Arc<Mutex<Option<BufReader<UnixStream>>>>,
    snapshot: OmarchySnapshot,
    // Shared so that cloned adapter handles warn only once between them;
    // an atomic flag is sufficient because it carries no payload.
    warned_lock_unsupported: std::sync::Arc<AtomicBool>,
}

impl OmarchyDesktop {
    /// Resolves process environment. Call only from `main` after tool-mode
    /// dispatch; tests use [`Self::with_paths`].
    #[must_use]
    pub fn system() -> Self {
        let request_socket = match (
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE"),
        ) {
            (Some(runtime), Some(signature)) if Path::new(&runtime).is_absolute() => Some(
                PathBuf::from(runtime)
                    .join("hypr")
                    .join(signature)
                    .join(".socket.sock"),
            ),
            _ => None,
        };
        let event_socket = request_socket
            .as_ref()
            .and_then(|path| path.parent())
            .map(|base| base.join(".socket2.sock"));
        Self::with_optional_paths(request_socket, event_socket)
    }

    fn with_optional_paths(request_socket: Option<PathBuf>, event_socket: Option<PathBuf>) -> Self {
        Self {
            request_socket,
            event_socket,
            event_reader: std::sync::Arc::new(Mutex::new(None)),
            snapshot: OmarchySnapshot::system(),
            warned_lock_unsupported: std::sync::Arc::new(AtomicBool::new(false)),
        }
    }

    /// `Ok(None)` is the deliberately undetermined lock observation and
    /// must not change a display.
    pub(crate) async fn locked(&self) -> Result<Option<bool>, MonitorError> {
        let socket = self
            .request_socket
            .as_deref()
            .ok_or(MonitorError::NoDesktopSession)?;
        let value = query_json(socket, b"j/monitors")
            .await
            .map_err(|_| MonitorError::Ipc)?;
        classify_monitors(&value)
    }
}

#[async_trait]
impl DesktopIntegration for OmarchyDesktop {
    async fn event_line(&self) -> Result<String, DesktopSourceError> {
        let path = self
            .event_socket
            .as_deref()
            .ok_or(DesktopSourceError::NoDesktopSession)?;
        let mut reader = self.event_reader.lock().await;
        if reader.is_none() {
            let stream = UnixStream::connect(path)
                .await
                .map_err(|_| DesktopSourceError::Ipc)?;
            *reader = Some(BufReader::new(stream));
        }
        match read_event_line(reader.as_mut().ok_or(DesktopSourceError::Ipc)?).await {
            Err(error) => {
                *reader = None;
                Err(error)
            }
            Ok(line) => Ok(line),
        }
    }

    async fn context(&self) -> Result<DesktopContext, DesktopSourceError> {
        let socket = self
            .request_socket
            .as_deref()
            .ok_or(DesktopSourceError::NoDesktopSession)?;
        query_json(socket, b"j/activewindow")
            .await
            .map_err(|_| DesktopSourceError::Ipc)
            .and_then(|value| parse_context(&value).ok_or(DesktopSourceError::Ipc))
    }

    async fn lock_state(&self) -> Result<Option<bool>, DesktopSourceError> {
        self.locked().await.map_err(|error| match error {
            MonitorError::NoDesktopSession => DesktopSourceError::NoDesktopSession,
            MonitorError::Unsupported => {
                // Warn once, then keep probing at the scheduler's
                // capped interval.
                if !self.warned_lock_unsupported.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "Hyprland does not report the lock signal; desktop lock detection is unavailable"
                    );
                }
                DesktopSourceError::Unsupported
            }
            MonitorError::Ipc | MonitorError::Invalid => DesktopSourceError::Ipc,
        })
    }

    async fn snapshot(
        &self,
        force_integration: bool,
        needs: &DesktopSnapshotNeeds,
    ) -> Result<DesktopSnapshot, DesktopSourceError> {
        Ok(self.snapshot.sample(force_integration, needs).await)
    }

    async fn control_test_snapshot(
        &self,
        needs: &DesktopSnapshotNeeds,
    ) -> Result<DesktopSnapshot, DesktopSourceError> {
        Ok(self.snapshot.control_test_sample(needs).await)
    }

    fn applications(
        &self,
    ) -> (
        Vec<myxstream_ipc::dto::deck::general::DesktopApplication>,
        Vec<myxstream_ipc::dto::deck::general::DesktopId>,
    ) {
        let rows = self.snapshot.application_rows();
        (rows.applications, rows.browser_ids)
    }

    fn ai_usage_agents(&self) -> Vec<myxstream_ipc::dto::deck::general::AiUsageAgentSource> {
        self.snapshot
            .ai_usage_agents()
            .into_iter()
            .filter_map(|agent| {
                Some(myxstream_ipc::dto::deck::general::AiUsageAgentSource {
                    id: myxstream_ipc::dto::deck::general::EntryText::new(agent.id).ok()?,
                    name: myxstream_ipc::dto::deck::general::EntryText::new(agent.name).ok()?,
                    limits: myxstream_ipc::types::BoundedVec::new(
                        agent
                            .limits
                            .into_iter()
                            .filter_map(|limit| {
                                myxstream_ipc::dto::deck::general::EntryText::new(limit.label).ok()
                            })
                            .collect(),
                    )
                    .ok()?,
                })
            })
            .collect()
    }

    fn clock_pair(&self) -> Result<ClockPair, DesktopSourceError> {
        use rustix::time::{ClockId, clock_gettime};
        let monotonic = clock_gettime(ClockId::Monotonic);
        let boottime = clock_gettime(ClockId::Boottime);
        Ok(ClockPair {
            monotonic: timespec_duration(monotonic)?,
            boottime: timespec_duration(boottime)?,
        })
    }
}

fn timespec_duration(value: rustix::time::Timespec) -> Result<Duration, DesktopSourceError> {
    Ok(Duration::new(
        u64::try_from(value.tv_sec).map_err(|_| DesktopSourceError::Ipc)?,
        u32::try_from(value.tv_nsec).map_err(|_| DesktopSourceError::Ipc)?,
    ))
}

async fn query_json(path: &Path, command: &[u8]) -> Result<Value, io::Error> {
    let stream = tokio::time::timeout(QUERY_TIMEOUT, UnixStream::connect(path))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop IPC connect timed out"))??;
    query_stream_timeout(stream, command).await
}

async fn query_stream_timeout(mut stream: UnixStream, command: &[u8]) -> Result<Value, io::Error> {
    tokio::time::timeout(QUERY_TIMEOUT, stream.write_all(command))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop IPC write timed out"))??;
    tokio::time::timeout(QUERY_TIMEOUT, read_json_reply(&mut stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop IPC read timed out"))?
}

/// One bounded read of at most `MAX_REPLY + 1` bytes: a reply that fills
/// the extra byte is too large. `read_buf` reads into the spare capacity, so
/// the buffer is never zeroed first.
async fn read_json_reply(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<Value, io::Error> {
    let mut bytes = Vec::with_capacity(MAX_REPLY + 1);
    stream.read_buf(&mut bytes).await?;
    if bytes.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "reply missing"));
    }
    if bytes.len() > MAX_REPLY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reply too large",
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

async fn read_event_line(reader: &mut BufReader<UnixStream>) -> Result<String, DesktopSourceError> {
    const MAX_EVENT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    loop {
        let buffer = reader
            .fill_buf()
            .await
            .map_err(|_| DesktopSourceError::Ipc)?;
        if buffer.is_empty() {
            return Err(DesktopSourceError::Ipc);
        }
        let count = buffer
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |position| position + 1);
        if bytes.len().saturating_add(count) > MAX_EVENT {
            return Err(DesktopSourceError::Ipc);
        }
        let complete = buffer.get(count.saturating_sub(1)) == Some(&b'\n');
        bytes.extend_from_slice(buffer.get(..count).ok_or(DesktopSourceError::Ipc)?);
        reader.consume(count);
        if complete {
            return String::from_utf8(bytes).map_err(|_| DesktopSourceError::Ipc);
        }
    }
}

fn parse_context(value: &Value) -> Option<DesktopContext> {
    let object = value.as_object()?;
    let application_class = match object.get("class") {
        Some(value) => value.as_str()?,
        None => "",
    };
    let workspace = match object.get("workspace") {
        Some(Value::Object(workspace)) => match workspace.get("name") {
            Some(value) => value.as_str()?,
            None => "",
        },
        Some(_) | None => "",
    };
    Some(DesktopContext {
        available: true,
        application_class: application_class.trim().to_owned(),
        workspace: workspace.trim().to_owned(),
        source: String::from("hyprland"),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum MonitorError {
    #[error("desktop session unavailable")]
    NoDesktopSession,
    #[error("desktop lock IPC unavailable")]
    Ipc,
    #[error("desktop lock signal unsupported")]
    Unsupported,
    #[error("invalid desktop monitor reply")]
    Invalid,
}

/// LOCK wins, a reporting monitor without WORKSPACE is unlocked,
/// all reporting WORKSPACE blockers are unknown.
pub(crate) fn classify_monitors(value: &Value) -> Result<Option<bool>, MonitorError> {
    let monitors = value
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or(MonitorError::Invalid)?;
    let mut readable = Vec::new();
    for monitor in monitors {
        let monitor = monitor.as_object().ok_or(MonitorError::Invalid)?;
        let Some(blockers) = monitor.get("solitaryBlockedBy") else {
            continue;
        };
        let blockers = blockers.as_array().ok_or(MonitorError::Invalid)?;
        let blockers = blockers
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .ok_or(MonitorError::Invalid)?;
        readable.push(blockers);
    }
    if readable.is_empty() {
        return Err(MonitorError::Unsupported);
    }
    if readable.iter().any(|blockers| blockers.contains(&"LOCK")) {
        return Ok(Some(true));
    }
    if readable
        .iter()
        .any(|blockers| !blockers.contains(&"WORKSPACE"))
    {
        return Ok(Some(false));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::query_stream;
