//! Per-plugin stdout, stderr and SDK log.

use std::collections::VecDeque;
use std::fs::{self, File, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{FileExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myxstream_core::secret::Secret;
use myxstream_core::values::PackageId;
use rustix::fs::{Mode, OFlags, open};
use rustix::process::Pid;
use tokio::io::AsyncReadExt as _;
use tokio::net::unix::pipe::Receiver;
use tokio::sync::{mpsc, oneshot};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep_until};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_JOURNAL_BYTES: usize = 4 * 1024;
const JOURNAL_RATE: usize = 50;
const RATE_WINDOW: Duration = Duration::from_secs(1);
const REPORT_WINDOW: Duration = Duration::from_secs(10);
const TRUNCATED: &str = " [truncated]";

pub(in crate::plugin_host) fn path(state: &Path, package: &PackageId) -> PathBuf {
    state.join("logs/plugins").join(format!("{package}.log"))
}

fn rotated(path: &Path) -> PathBuf {
    path.with_extension("log.1")
}

pub(super) fn remove(state: &Path, package: &PackageId) -> Result<(), myxstream_store::StoreError> {
    use myxstream_store::atomic::remove_recovery_file;
    let log = path(state, package);
    remove_recovery_file(state, &log).and(remove_recovery_file(state, &rotated(&log)))
}

/// The rate window belongs to the installation across launches. The drain and
/// host may both report an expired window. They hold this lock only to update
/// bounded counters, then emit the event outside the lock.
#[derive(Clone)]
pub(super) struct Journal {
    package: PackageId,
    window: Arc<Mutex<JournalWindow>>,
}

impl Journal {
    pub(super) fn new(package: PackageId) -> Self {
        Self {
            package,
            window: Arc::default(),
        }
    }

    fn admit(&self, now: Instant) -> bool {
        self.report(now);
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while window
            .lines
            .front()
            .is_some_and(|at| now.duration_since(*at) >= RATE_WINDOW)
        {
            window.lines.pop_front();
        }
        if window.lines.len() >= JOURNAL_RATE {
            window.dropped = window.dropped.saturating_add(1);
            window.report_at.get_or_insert_with(|| now + REPORT_WINDOW);
            return false;
        }
        window.lines.push_back(now);
        true
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .report_at
    }

    pub(super) fn report(&self, now: Instant) {
        let dropped = {
            let mut window = self
                .window
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if window.report_at.is_none_or(|at| now < at) {
                return;
            }
            window.report_at = None;
            std::mem::take(&mut window.dropped)
        };
        tracing::info!(plugin = %self.package, "dropped {dropped} SDK log lines");
    }
}

#[derive(Default)]
struct JournalWindow {
    lines: VecDeque<Instant>,
    dropped: u64,
    report_at: Option<Instant>,
}

pub(super) struct Log {
    file: File,
    path: PathBuf,
    remaining: usize,
    needs_newline: bool,
    journal: Journal,
}

fn open_log(path: &Path, create: OFlags) -> io::Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDWR
            | OFlags::APPEND
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC
            | create,
        Mode::RUSR | Mode::WUSR,
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("plugin log must be a regular file"));
    }
    file.set_permissions(Permissions::from_mode(0o600))?;
    Ok(file)
}

impl Log {
    pub(super) fn open(state: &Path, journal: Journal) -> io::Result<Self> {
        let dir = state.join("logs/plugins");
        fs::create_dir_all(&dir)?;
        let path = path(state, &journal.package);
        let file = open_log(&path, OFlags::CREATE)?;
        let original = file.metadata()?.len();
        let length = original.min(MAX_BYTES as u64);
        if original > length {
            file.set_len(length)?;
        }
        let mut last = [0; 1];
        let needs_newline = length
            .checked_sub(1)
            .is_some_and(|offset| file.read_exact_at(&mut last, offset).is_ok() && last != *b"\n");
        Ok(Self {
            file,
            path,
            remaining: MAX_BYTES.saturating_sub(usize::try_from(length).unwrap_or(MAX_BYTES)),
            needs_newline,
            journal,
        })
    }

    async fn begin(&mut self, pid: Pid) {
        let now = time::OffsetDateTime::now_utc();
        let stamp = now
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| now.unix_timestamp().to_string());
        let marker = format!("[{stamp}] launch pid={pid}\n");
        if marker.len().saturating_add(usize::from(self.needs_newline)) > self.remaining {
            let path = self.path.clone(); // clone: the rotation worker owns its path.
            let rotated = spawn_blocking(move || {
                fs::rename(&path, rotated(&path))?;
                open_log(&path, OFlags::CREATE | OFlags::EXCL)
            })
            .await;
            let Ok(Ok(file)) = rotated else {
                tracing::warn!(plugin = %self.journal.package, "plugin log could not rotate");
                self.remaining = 0;
                return;
            };
            self.file = file;
            self.remaining = MAX_BYTES;
            self.needs_newline = false;
        }
        let marker = if self.needs_newline {
            format!("\n{marker}")
        } else {
            marker
        };
        self.append(marker.into_bytes()).await;
    }

    async fn append(&mut self, data: Vec<u8>) {
        let limit = self.remaining.min(data.len());
        if limit == 0 {
            return;
        }
        self.remaining = self.remaining.saturating_sub(limit);
        // Use a blocking writer without losing ownership if a shutdown
        // request arrives while the write is in progress.
        let result = self.file.try_clone().map(|mut file| {
            spawn_blocking(move || file.write_all(data.get(..limit).unwrap_or_default()))
        });
        let written = match result {
            Ok(write) => matches!(write.await, Ok(Ok(()))),
            Err(_) => false,
        };
        if !written {
            tracing::warn!("plugin output could not be written");
            self.remaining = 0;
        }
    }

    pub(super) async fn drain(
        mut self,
        mut input: Receiver,
        mut sdk: mpsc::Receiver<String>,
        value: Secret<String>,
        mut stop: oneshot::Receiver<()>,
        launch: (String, Pid),
    ) {
        let (name, pid) = launch;
        self.begin(pid).await;
        let mut process_text = Redactor::new(value.expose().as_bytes());
        let mut buffer = [0; 8192];
        let mut input_open = true;
        let mut sdk_open = true;
        while input_open || sdk_open {
            let report_at = self.journal.deadline();
            tokio::select! {
                () = wait_for_report(report_at) => self.journal.report(Instant::now()),
                _ = &mut stop => {
                    while let Ok(message) = sdk.try_recv() {
                        self.sdk_message(&name, &message, &value).await;
                    }
                    // The group is gone. Drain what was already written,
                    // even if an out-of-group descendant kept the pipe open.
                    for _ in 0..128 {
                        let Ok(read) = input.try_read(&mut buffer) else { break };
                        if read == 0 { break }
                        process_text.push(buffer.get(..read).unwrap_or_default());
                        self.append(process_text.take(false)).await;
                    }
                    break;
                }
                read = input.read(&mut buffer), if input_open => {
                    match read {
                        Ok(0) | Err(_) => input_open = false,
                        Ok(read) => {
                            if self.remaining > 0 {
                                process_text.push(buffer.get(..read).unwrap_or_default());
                                self.append(process_text.take(false)).await;
                            }
                        }
                    }
                }
                message = sdk.recv(), if sdk_open => {
                    if let Some(message) = message {
                        self.sdk_message(&name, &message, &value).await;
                    } else {
                        sdk_open = false;
                    }
                }
            }
        }
        self.append(process_text.take(true)).await;
    }

    async fn sdk_message(&mut self, name: &str, message: &str, value: &Secret<String>) {
        let mut redactor = Redactor::new(value.expose().as_bytes());
        redactor.push(format!("[{name}] {message}").as_bytes());
        let mut line = redactor.take(true);
        if self.journal.admit(Instant::now()) {
            tracing::info!("{}", journal_line(&String::from_utf8_lossy(&line)));
        }
        line.push(b'\n');
        self.append(line).await;
    }
}

async fn wait_for_report(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn journal_line(text: &str) -> String {
    let mut line: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if line.len() > MAX_JOURNAL_BYTES {
        let mut end = MAX_JOURNAL_BYTES.saturating_sub(TRUNCATED.len());
        while !line.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        line.truncate(end);
        line.push_str(TRUNCATED);
    }
    line
}

struct Redactor<'a> {
    value: &'a [u8],
    pending: Vec<u8>,
}

impl<'a> Redactor<'a> {
    fn new(value: &'a [u8]) -> Self {
        Self {
            value,
            pending: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    fn take(&mut self, flush: bool) -> Vec<u8> {
        let mut safe = Vec::new();
        let mut remaining = self.pending.as_slice();
        while let Some(found) = remaining
            .windows(self.value.len())
            .position(|word| word == self.value)
        {
            let (before, tail) = remaining.split_at(found);
            safe.extend_from_slice(before);
            safe.extend_from_slice(b"[REDACTED]");
            remaining = tail.get(self.value.len()..).unwrap_or_default();
        }
        let retained = if flush {
            0
        } else {
            (1..self.value.len())
                .rev()
                .find(|length| remaining.ends_with(self.value.get(..*length).unwrap_or_default()))
                .unwrap_or(0)
        };
        let (ready, retained) = remaining.split_at(remaining.len().saturating_sub(retained));
        safe.extend_from_slice(ready);
        self.pending = retained.to_vec();
        safe
    }
}

#[cfg(test)]
mod tests;
