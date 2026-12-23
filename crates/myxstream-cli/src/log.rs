//! `cli.log` and the `--debug` mirror.
//!
//! The binary installs one `tracing` subscriber with a layer that writes the line format
//! `%(asctime)s %(levelname)s %(name)s: %(message)s` with a local
//! `YYYY-MM-DD HH:MM:SS,mmm` timestamp, to `$XDG_STATE_HOME/myxstream/cli.log`
//! (append, created on every invocation, one retained rotation at 5 MiB), at INFO, or DEBUG
//! when `--debug` was given, which also mirrors every record to stderr.
//! Each record is one `write` of the whole line, so concurrent CLI processes
//! append whole records (`O_APPEND`).

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use myxstream_core::roots::Roots;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

use crate::localtime::Zone;
use crate::output::terminal;

/// The active-file rotation point.
const LOG_CAP_BYTES: u64 = 5 * 1024 * 1024;
/// A non-report event cannot put an unbounded record into the file.
const MAX_RECORD_BODY_BYTES: usize = 4 * 1024;
/// The hot path never waits longer than this for another CLI's rotation.
const LOCK_WAIT: Duration = Duration::from_millis(20);
const LOCK_RETRY: Duration = Duration::from_millis(1);

/// Best-effort creation, rotation and opening of `cli.log`, then best-effort
/// subscriber installation. Logging never changes the
/// command's outcome.
pub(crate) fn install(roots: &Roots, debug: bool) {
    let directory = roots.state_dir().to_path_buf();
    let file_enabled = AtomicBool::new(access_log(&directory, None));
    let layer = CliLog {
        directory,
        file_enabled,
        max: if debug { Level::DEBUG } else { Level::INFO },
        mirror: debug,
        zone: Zone::from_process(),
    };
    let subscriber = tracing_subscriber::registry().with(layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// Serialises rotation and one optional record through a separate inode. A
/// contended lock is retried for at most 20 ms; this operation is skipped if
/// it remains held. Holding the lock through the one `O_APPEND` write makes
/// the active file at most one bounded record larger than the cap.
fn access_log(directory: &Path, record: Option<&[u8]>) -> bool {
    let Some((mut file, _lock)) = open_locked(directory) else {
        return false;
    };
    record.is_none_or(|record| file.write_all(record).is_ok())
}

/// Opens the active file while retaining the acquired lock beside it.
fn open_locked(directory: &Path) -> Option<(File, File)> {
    std::fs::create_dir_all(directory).ok()?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("cli.log.lock"))
        .ok()?;
    if !lock_bounded(&lock) {
        return None;
    }
    let path = directory.join("cli.log");
    if !prepare_active(&path) {
        return None;
    }
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .ok()?;
    Some((file, lock))
}

/// Tries the advisory lock without ever turning a stopped holder into a
/// stopped command.
fn lock_bounded(lock: &File) -> bool {
    let started = Instant::now();
    loop {
        if lock.try_lock().is_ok() {
            return true;
        }
        if started.elapsed() >= LOCK_WAIT {
            return false;
        }
        std::thread::sleep(LOCK_RETRY);
    }
}

/// Atomically replaces the one retained file. If replacement is impossible,
/// truncates the active file in place; if that also fails, the caller writes
/// nothing for this invocation.
fn prepare_active(path: &Path) -> bool {
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.len() >= LOG_CAP_BYTES) {
        return true;
    }
    std::fs::rename(path, path.with_file_name("cli.log.1")).is_ok()
        || OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .is_ok()
}

/// The `cli.log` writer and `--debug` mirror.
struct CliLog {
    directory: PathBuf,
    /// A failed file operation disables file logging for this invocation, so
    /// lock contention costs at most one bounded wait in total.
    file_enabled: AtomicBool,
    max: Level,
    mirror: bool,
    zone: Zone,
}

impl<S: Subscriber> Layer<S> for CliLog {
    fn enabled(&self, metadata: &Metadata<'_>, _context: Context<'_, S>) -> bool {
        *metadata.level() <= self.max
    }

    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        if *metadata.level() > self.max {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut body = String::new();
        let _ = write!(
            body,
            "{} {}: {}",
            level_name(*metadata.level()),
            metadata.target(),
            fields.message
        );
        body.push_str(&fields.rest);
        let body = bounded_one_line(&body, MAX_RECORD_BODY_BYTES);
        let mut line = self.timestamp(SystemTime::now());
        line.push(' ');
        line.push_str(&body);
        line.push('\n');
        if self.file_enabled.load(Ordering::Relaxed)
            && !access_log(&self.directory, Some(line.as_bytes()))
        {
            self.file_enabled.store(false, Ordering::Relaxed);
        }
        if self.mirror {
            terminal::stderr_record(line.as_bytes());
        }
    }
}

/// Replaces line/control separators and truncates at a UTF-8 boundary.
fn bounded_one_line(value: &str, max_bytes: usize) -> String {
    let mut result = String::with_capacity(value.len().min(max_bytes));
    for character in value.chars() {
        let character = if character.is_control() {
            ' '
        } else {
            character
        };
        if result.len() + character.len_utf8() > max_bytes {
            break;
        }
        result.push(character);
    }
    result
}

impl CliLog {
    /// `YYYY-MM-DD HH:MM:SS,mmm` in local time (the
    /// milliseconds are truncated).
    fn timestamp(&self, now: SystemTime) -> String {
        let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let seconds = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
        let offset = self.zone.offset_at(seconds);
        format_local(seconds, since.subsec_millis(), offset)
    }
}

/// Formats Unix time `seconds` (+ `millis`) at UTC offset `offset`.
fn format_local(seconds: i64, millis: u32, offset: i32) -> String {
    let utc = time::OffsetDateTime::from_unix_timestamp(seconds)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    // `checked_to_offset`: `to_offset` panics when the shift leaves the
    // year range (a clock at the 9999/0001 edge); keep UTC then.
    let local = time::UtcOffset::from_whole_seconds(offset)
        .ok()
        .and_then(|offset| utc.checked_to_offset(offset))
        .unwrap_or(utc);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02},{millis:03}",
        local.year(),
        u8::from(local.month()),
        local.day(),
        local.hour(),
        local.minute(),
        local.second()
    )
}

/// The level names of the log line format.
const fn level_name(level: Level) -> &'static str {
    match level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARNING",
        Level::INFO => "INFO",
        Level::DEBUG | Level::TRACE => "DEBUG",
    }
}

/// The event's `message`, and any other fields as ` name=value`.
#[derive(Default)]
struct Fields {
    message: String,
    rest: String,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.rest, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.rest, " {}={value:?}", field.name());
        }
    }
}

#[cfg(test)]
mod tests;
