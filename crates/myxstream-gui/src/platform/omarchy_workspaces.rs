//! The Omarchy workspace follower behind
//! [`VirtualDeckDesktop::follow_workspaces`](crate::platform::virtual_deck::VirtualDeckDesktop::follow_workspaces).
//!
//! Hyprland announces workspace changes on its event socket
//! (`$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket2.sock`, one
//! `EVENT>>DATA` line per event). On an event that can change the workspace
//! a monitor shows, the follower asks the request socket (`.socket.sock`)
//! for `j/monitors`, the request `hyprctl -j monitors` sends, and delivers
//! each monitor's `activeWorkspace.name`. Reading is all it does: nothing
//! is dispatched and no rule or configuration is written.
//!
//! [`outputs_from_env`] answers the Monitor and Workspace fields of the
//! virtual deck from `j/monitors`, `j/workspaces` and
//! `j/clients`, the requests `hyprctl -j` sends, equally read only.
//!
//! A workspace is keyed by its name. A numbered workspace's name is its
//! number, and a named workspace keeps its name when Hyprland destroys it
//! empty and creates it again, which its id does not. Any failure delivers
//! `None`, so every surface shows, and the follower reconnects.

use std::ffi::OsStr;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::platform::virtual_deck::{
    DesktopOutput, SinkStatus, WorkspaceFollower, WorkspaceReport, WorkspaceSink,
};

/// How long one event-socket read waits, so a stop is seen promptly.
const EVENT_POLL: Duration = Duration::from_millis(250);
/// The pause before reconnecting a lost or refused event socket.
const RECONNECT: Duration = Duration::from_secs(2);
/// The bound of one `j/monitors` request (the placement seam's bound).
const QUERY_TIMEOUT: Duration = Duration::from_millis(350);
/// The largest `j/monitors` reply read.
const MAX_REPLY_BYTES: u64 = 1024 * 1024;
/// The longest event line kept; a longer one is skipped to its newline.
const MAX_EVENT_LINE: usize = 64 * 1024;
/// The longest monitor or workspace name accepted.
const MAX_NAME_BYTES: usize = 256;
/// The events after which the workspace a monitor shows may have changed
/// (Hyprland IPC events list).
const WORKSPACE_EVENTS: [&str; 12] = [
    "workspace",
    "workspacev2",
    "focusedmon",
    "focusedmonv2",
    "moveworkspace",
    "moveworkspacev2",
    "renameworkspace",
    "monitoradded",
    "monitoraddedv2",
    "monitorremoved",
    "monitorremovedv2",
    "configreloaded",
];

/// Starts the follower on the sockets of the Hyprland instance in the
/// process environment; `None` without that instance (another desktop) or
/// when its thread cannot start.
pub(super) fn follow_from_env(sink: WorkspaceSink) -> Option<WorkspaceFollower> {
    let sockets = Sockets::from_env()?;
    follow(sockets, sink)
}

/// The outputs of the Hyprland instance in the process environment, with
/// their workspaces and whether a window of process `pid` is on them.
/// Empty without that instance or when a request
/// fails. Nothing is dispatched.
pub(super) fn outputs_from_env(pid: u32) -> Vec<DesktopOutput> {
    Sockets::from_env().map_or_else(Vec::new, |sockets| outputs(&sockets, pid))
}

fn outputs(sockets: &Sockets, pid: u32) -> Vec<DesktopOutput> {
    let query = |command: &[u8]| {
        request(&sockets.request, command).and_then(|reply| {
            serde_json::from_slice::<Value>(&reply)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        })
    };
    match (
        query(b"j/monitors"),
        query(b"j/workspaces"),
        query(b"j/clients"),
    ) {
        (Ok(monitors), Ok(workspaces), Ok(clients)) => {
            desktop_outputs(&monitors, &workspaces, &clients, pid)
        }
        (monitors, workspaces, clients) => {
            let error = [monitors.err(), workspaces.err(), clients.err()]
                .into_iter()
                .flatten()
                .next();
            tracing::debug!(?error, "desktop outputs unavailable");
            Vec::new()
        }
    }
}

/// `j/monitors`, `j/workspaces` and `j/clients` as the outputs a virtual
/// deck can be placed on. A monitor's logical size is its mode divided by
/// its scale, turned by a quarter-turn transform. Its workspaces are the
/// named, non-special workspaces Hyprland lists on it, in id order, with
/// the active one always present.
fn desktop_outputs(
    monitors: &Value,
    workspaces: &Value,
    clients: &Value,
    pid: u32,
) -> Vec<DesktopOutput> {
    let Some(monitors) = monitors.as_array() else {
        return Vec::new();
    };
    let bounded = |text: Option<&str>| {
        text.filter(|text| !text.is_empty() && text.len() <= MAX_NAME_BYTES)
            .map(str::to_owned)
    };
    let mut listed: Vec<(i64, String, String)> = workspaces
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|workspace| {
            let id = workspace.get("id").and_then(Value::as_i64)?;
            let name = bounded(workspace.get("name").and_then(Value::as_str))?;
            let monitor = bounded(workspace.get("monitor").and_then(Value::as_str))?;
            (id > 0 && !name.starts_with("special:")).then_some((id, monitor, name))
        })
        .collect();
    listed.sort_by_key(|(id, _, _)| *id);
    let app_monitors: Vec<i64> = clients
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|client| client.get("pid").and_then(Value::as_u64) == Some(u64::from(pid)))
        .filter_map(|client| client.get("monitor").and_then(Value::as_i64))
        .collect();
    let mut outputs: Vec<DesktopOutput> = Vec::new();
    for monitor in monitors {
        let Some(name) = bounded(monitor.get("name").and_then(Value::as_str)) else {
            continue;
        };
        if outputs.iter().any(|output| output.name == name) {
            continue;
        }
        let Some((width, height)) = logical_size(monitor) else {
            continue;
        };
        let active_workspace = bounded(
            monitor
                .get("activeWorkspace")
                .and_then(|workspace| workspace.get("name"))
                .and_then(Value::as_str),
        );
        let mut names: Vec<String> = listed
            .iter()
            .filter(|(_, on, _)| *on == name)
            .map(|(_, _, workspace)| workspace.to_owned())
            .collect();
        if let Some(active) = &active_workspace
            && !names.contains(active)
        {
            // clone: the list and the active marker each own the name.
            names.push(active.clone());
        }
        let has_app_window = monitor
            .get("id")
            .and_then(Value::as_i64)
            .is_some_and(|id| app_monitors.contains(&id));
        outputs.push(DesktopOutput {
            name,
            width,
            height,
            workspaces: names,
            active_workspace,
            has_app_window,
        });
    }
    outputs
}

/// A monitor's logical size: its mode over its scale, swapped by a
/// quarter-turn transform (1, 3, 5, 7).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "monitor modes and scales are small positive values, checked before the cast"
)]
fn logical_size(monitor: &Value) -> Option<(u32, u32)> {
    let width = monitor.get("width").and_then(Value::as_u64)?;
    let height = monitor.get("height").and_then(Value::as_u64)?;
    let scale = monitor
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0);
    let logical = |pixels: u64| {
        let value = (pixels as f64 / scale).round();
        (value >= 1.0 && value <= f64::from(u16::MAX)).then_some(value as u32)
    };
    let (width, height) = (logical(width)?, logical(height)?);
    let quarter_turn = monitor
        .get("transform")
        .and_then(Value::as_u64)
        .is_some_and(|transform| transform % 2 == 1);
    Some(if quarter_turn {
        (height, width)
    } else {
        (width, height)
    })
}

fn follow(sockets: Sockets, sink: WorkspaceSink) -> Option<WorkspaceFollower> {
    WorkspaceFollower::spawn(move |stop| Follower::new(sockets, sink).run(stop))
        .map_err(|error| {
            tracing::warn!(%error, "virtual deck workspace follower could not start");
        })
        .ok()
}

/// The two sockets of one Hyprland instance.
#[derive(Clone, Debug)]
struct Sockets {
    request: PathBuf,
    events: PathBuf,
}

impl Sockets {
    fn from_env() -> Option<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
        let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let instance = instance_dir(&runtime, &signature)?;
        Some(Self {
            request: instance.join(".socket.sock"),
            events: instance.join(".socket2.sock"),
        })
    }
}

/// The instance directory, resolved as the placement seam resolves it: a
/// long runtime directory whose `hypr` entry links elsewhere can exceed
/// `sockaddr_un.sun_path` unresolved.
fn instance_dir(runtime: &OsStr, signature: &OsStr) -> Option<PathBuf> {
    if !Path::new(runtime).is_absolute() || signature.is_empty() {
        return None;
    }
    let instance = PathBuf::from(runtime).join("hypr").join(signature);
    Some(std::fs::canonicalize(&instance).unwrap_or(instance))
}

/// What the follower last told the sink, or has yet to tell it.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Report {
    /// Each monitor's active workspace.
    Known(WorkspaceReport),
    /// The desktop cannot say; every surface shows.
    Unknown,
}

impl From<Option<WorkspaceReport>> for Report {
    fn from(observation: Option<WorkspaceReport>) -> Self {
        observation.map_or(Self::Unknown, Self::Known)
    }
}

impl From<Report> for Option<WorkspaceReport> {
    fn from(report: Report) -> Self {
        match report {
            Report::Known(workspaces) => Some(workspaces),
            Report::Unknown => None,
        }
    }
}

/// One event-socket read.
#[derive(Debug, Eq, PartialEq)]
enum Read {
    /// A complete line, without its newline.
    Line(Vec<u8>),
    /// Nothing complete yet.
    Pending,
    /// End of stream or a read error.
    Closed,
}

struct Follower {
    sockets: Sockets,
    sink: WorkspaceSink,
    /// The report the sink last took, so a repeat is not re-sent.
    delivered: Option<Report>,
    /// A report the sink was too busy to take.
    pending: Option<Report>,
    /// The sink has gone; the follower ends.
    closed: bool,
    /// The last `j/monitors` request failed; it is retried on every poll
    /// tick until one succeeds.
    stale: bool,
}

impl Follower {
    fn new(sockets: Sockets, sink: WorkspaceSink) -> Self {
        Self {
            sockets,
            sink,
            delivered: None,
            pending: None,
            closed: false,
            stale: false,
        }
    }

    fn run(mut self, stop: &AtomicBool) {
        while !self.stopped(stop) {
            match UnixStream::connect(&self.sockets.events)
                .and_then(|stream| stream.set_read_timeout(Some(EVENT_POLL)).map(|()| stream))
            {
                Ok(stream) => {
                    self.refresh();
                    self.listen(stream, stop);
                }
                Err(error) => tracing::debug!(%error, "workspace events unavailable"),
            }
            self.publish(None);
            self.pause(stop);
        }
    }

    fn stopped(&self, stop: &AtomicBool) -> bool {
        self.closed || stop.load(Ordering::Relaxed)
    }

    /// Reads events until the stream ends or the follower stops.
    fn listen(&mut self, stream: UnixStream, stop: &AtomicBool) {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        let mut overlong = false;
        while !self.stopped(stop) {
            self.flush();
            match next_line(&mut reader, &mut line, &mut overlong) {
                Read::Line(event) => {
                    if self.stale || is_workspace_event(&event) {
                        self.refresh();
                    }
                }
                Read::Pending => {
                    if self.stale {
                        self.refresh();
                    }
                }
                Read::Closed => return,
            }
        }
    }

    /// Waits [`RECONNECT`] in short steps, offering a busy observation
    /// again meanwhile.
    fn pause(&mut self, stop: &AtomicBool) {
        let until = Instant::now() + RECONNECT;
        while !self.stopped(stop) && Instant::now() < until {
            self.flush();
            std::thread::sleep(EVENT_POLL.min(until.saturating_duration_since(Instant::now())));
        }
    }

    /// Asks for each monitor's workspace and reports it, `None` when the
    /// request fails.
    fn refresh(&mut self) {
        let monitors = self.query();
        self.stale = monitors.is_none();
        self.publish(monitors);
    }

    /// Each monitor's active workspace, or `None` when the request fails.
    fn query(&self) -> Option<WorkspaceReport> {
        let result = request(&self.sockets.request, b"j/monitors").and_then(|reply| {
            serde_json::from_slice::<Value>(&reply)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        });
        match result {
            Ok(value) => active_workspaces(&value),
            Err(error) => {
                tracing::debug!(%error, "monitor workspaces unavailable");
                None
            }
        }
    }

    fn publish(&mut self, observation: Option<WorkspaceReport>) {
        let report = Report::from(observation);
        if self.delivered.as_ref() == Some(&report) && self.pending.is_none() {
            return;
        }
        self.pending = Some(report);
        self.flush();
    }

    fn flush(&mut self) {
        let Some(report) = self.pending.take() else {
            return;
        };
        // clone: the follower keeps what the sink took to suppress repeats.
        match (self.sink)(report.clone().into()) {
            SinkStatus::Taken => self.delivered = Some(report),
            SinkStatus::Busy => self.pending = Some(report),
            SinkStatus::Closed => self.closed = true,
        }
    }
}

/// Sends one request and reads the whole reply, bounded in time and size.
fn request(socket: &Path, command: &[u8]) -> io::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(QUERY_TIMEOUT))?;
    stream.set_write_timeout(Some(QUERY_TIMEOUT))?;
    stream.write_all(command)?;
    let mut reply = Vec::new();
    stream.take(MAX_REPLY_BYTES + 1).read_to_end(&mut reply)?;
    if reply.len() as u64 > MAX_REPLY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reply too large",
        ));
    }
    Ok(reply)
}

/// Reads at most to the next newline. A line longer than
/// [`MAX_EVENT_LINE`] is dropped up to and including its newline.
fn next_line(reader: &mut impl io::BufRead, line: &mut Vec<u8>, overlong: &mut bool) -> Read {
    let room = MAX_EVENT_LINE.saturating_sub(line.len()).saturating_add(1);
    let limit = u64::try_from(room).unwrap_or(u64::MAX);
    match reader.by_ref().take(limit).read_until(b'\n', line) {
        Ok(_) if line.last() == Some(&b'\n') => {
            line.pop();
            let complete = std::mem::take(line);
            if std::mem::take(overlong) {
                Read::Pending
            } else {
                Read::Line(complete)
            }
        }
        Ok(_) if line.len() > MAX_EVENT_LINE => {
            line.clear();
            *overlong = true;
            Read::Pending
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ) =>
        {
            Read::Pending
        }
        // The stream ended (inside a line or not), or failed.
        Ok(_) | Err(_) => Read::Closed,
    }
}

fn is_workspace_event(line: &[u8]) -> bool {
    let name = line
        .windows(2)
        .position(|pair| pair == b">>")
        .and_then(|end| line.get(..end))
        .unwrap_or(line);
    WORKSPACE_EVENTS
        .iter()
        .any(|event| event.as_bytes() == name)
}

/// `j/monitors` as monitor name to active workspace name, and the focused
/// monitor (`"focused": true`, where the user is). A
/// monitor without a usable name or active workspace is left out, so a
/// surface on it shows.
fn active_workspaces(value: &Value) -> Option<WorkspaceReport> {
    let monitors = value.as_array()?;
    let bounded = |text: Option<&str>| {
        text.filter(|text| !text.is_empty() && text.len() <= MAX_NAME_BYTES)
            .map(str::to_owned)
    };
    let mut report = WorkspaceReport::default();
    for monitor in monitors {
        let Some(name) = bounded(monitor.get("name").and_then(Value::as_str)) else {
            continue;
        };
        let Some(workspace) = bounded(
            monitor
                .get("activeWorkspace")
                .and_then(|workspace| workspace.get("name"))
                .and_then(Value::as_str),
        ) else {
            continue;
        };
        if report.focused.is_none() && monitor.get("focused").and_then(Value::as_bool) == Some(true)
        {
            // clone: the report names the focused output and maps it.
            report.focused = Some(name.clone());
        }
        report.shown.insert(name, workspace);
    }
    Some(report)
}

#[cfg(test)]
#[path = "omarchy_workspaces_test.rs"]
mod tests;
