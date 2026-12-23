//! Node-host config files in `CFG` = `$XDG_CONFIG_HOME/pipewire`.
//! Blocking file-system
//! work: the supervisor calls these through `spawn_blocking`.
//!
//! Writes are atomic (temporary sibling, `fsync`, rename). Nothing is written through a symlinked fragment
//! directory, and the sweep removes only regular files whose names parse
//! back into a host this daemon writes (`myxstream-strip-<id>.conf` or
//! `myxstream-mix-<id>.conf`, with `<id>` in safe form) plus their real
//! `.d` directories, and this module's own crash-left temporary files
//! (`.<host>.<pid>.<serial>.tmp`, regular files only).

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use myxstream_mixer::Error;

use super::config::{
    CONFIG_PREFIX, FRAGMENT_NAME, HOST_TEMPLATE, HostKind, host_file_name, is_safe_id,
};

/// The suffix every host config name ends with.
const CONFIG_SUFFIX: &str = ".conf";

/// Distinguishes this process's concurrent temporary files.
static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

fn io_error(what: &str, path: &Path, error: &io::Error) -> Error {
    Error::Backend(format!("could not {what} {}: {error}", path.display()))
}

/// Replace `path` with `bytes` atomically. A symlink at `path` is replaced,
/// never written through.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unnamed config path"))?;
    let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(".{name}.{}.{serial}.tmp", std::process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _cleanup = fs::remove_file(&temp);
    }
    written
}

/// Create the fragment directory, refusing anything at that path that is not
/// a real directory (a symlink could point outside `CFG`).
fn ensure_fragment_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the fragment directory path is not a directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(path),
        Err(error) => Err(error),
    }
}

/// Write the host config, then the fragment.
pub(crate) fn write_node(
    dir: &Path,
    kind: HostKind,
    id: &str,
    fragment: &str,
) -> Result<PathBuf, Error> {
    let host_name = host_file_name(kind, id)?;
    fs::create_dir_all(dir).map_err(|error| io_error("create", dir, &error))?;
    let host = dir.join(&host_name);
    write_atomic(&host, HOST_TEMPLATE.as_bytes())
        .map_err(|error| io_error("write", &host, &error))?;
    let fragment_dir = dir.join(format!("{host_name}.d"));
    ensure_fragment_dir(&fragment_dir)
        .map_err(|error| io_error("create", &fragment_dir, &error))?;
    let fragment_path = fragment_dir.join(FRAGMENT_NAME);
    write_atomic(&fragment_path, fragment.as_bytes())
        .map_err(|error| io_error("write", &fragment_path, &error))?;
    Ok(host)
}

/// Removal: unlink the host file (missing is fine) and remove the
/// `.d` directory recursively, ignoring errors. A `.d` path that is not a
/// real directory is left alone.
pub(crate) fn remove_node(dir: &Path, kind: HostKind, id: &str) -> Result<(), Error> {
    let host_name = host_file_name(kind, id)?;
    let host = dir.join(&host_name);
    if let Err(error) = fs::remove_file(&host)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(path = %host.display(), %error, "could not remove a host config");
    }
    let fragment_dir = dir.join(format!("{host_name}.d"));
    match fs::symlink_metadata(&fragment_dir) {
        Ok(metadata) if metadata.is_dir() => {
            if let Err(error) = fs::remove_dir_all(&fragment_dir) {
                tracing::debug!(path = %fragment_dir.display(), %error, "could not remove a fragment directory");
            }
        }
        Ok(_) => {
            tracing::warn!(path = %fragment_dir.display(), "left a fragment path that is not a directory");
        }
        Err(_) => {}
    }
    Ok(())
}

/// What the sweep decides for one directory entry name.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Verdict {
    /// Not a host config name at all (not `myxstream-*.conf`).
    Ignore,
    /// Owned by a tracked process: keep.
    Live,
    /// A `myxstream-*.conf` name this daemon cannot have written: keep, warn.
    Unrecognised,
    /// An orphaned host config of ours: remove it and its `.d` directory.
    Remove(HostKind, String),
    /// A temporary file [`write_atomic`] left behind by a crash between its
    /// create and rename: `.<host config name>.<pid>.<serial>.tmp` for a host
    /// config name of ours.
    StaleTemp,
}

/// Whether `text` is a non-empty run of ASCII digits.
fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `.<host>.<pid>.<serial>.tmp` → `<host>`, or `None`.
fn temp_host(name: &str) -> Option<&str> {
    let rest = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    let (rest, serial) = rest.rsplit_once('.')?;
    let (host, pid) = rest.rsplit_once('.')?;
    (digits(serial) && digits(pid)).then_some(host)
}

/// The pure decision for one file name.
pub(crate) fn classify(name: &str, live: &BTreeSet<String>) -> Verdict {
    if let Some(host) = temp_host(name) {
        return match classify(host, &BTreeSet::new()) {
            Verdict::Remove(..) => Verdict::StaleTemp,
            _ => Verdict::Ignore,
        };
    }
    let Some(stem) = name
        .strip_prefix(CONFIG_PREFIX)
        .and_then(|rest| rest.strip_suffix(CONFIG_SUFFIX))
    else {
        return Verdict::Ignore;
    };
    if live.contains(name) {
        return Verdict::Live;
    }
    let (kind, id) = stem.split_once('-').unwrap_or((stem, ""));
    match HostKind::parse(kind) {
        Some(kind) if is_safe_id(id) => Verdict::Remove(kind, id.to_owned()),
        _ => Verdict::Unrecognised,
    }
}

/// Remove every orphaned host config and every stale temporary of
/// ours, sorted by name; returns how many entries were removed. A missing
/// `CFG` is empty.
pub(crate) fn sweep(dir: &Path, live: &BTreeSet<String>) -> Result<usize, Error> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(io_error("read", dir, &error)),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| classify(name, live) != Verdict::Ignore)
        .collect();
    names.sort();
    let mut removed = 0_usize;
    for name in names {
        let path = dir.join(&name);
        // Only regular files: never a symlink, directory or device.
        if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_file()) {
            tracing::warn!(config = %name, "skipping a config path that is not a regular file");
            continue;
        }
        match classify(&name, live) {
            Verdict::Remove(kind, id) => {
                remove_node(dir, kind, &id)?;
                removed += 1;
            }
            Verdict::StaleTemp => match fs::remove_file(&path) {
                Ok(()) => {
                    tracing::info!(file = %name, "removed a stale temporary config");
                    removed += 1;
                }
                Err(error) => {
                    tracing::warn!(file = %name, %error, "could not remove a stale temporary config");
                }
            },
            Verdict::Unrecognised => {
                tracing::warn!(config = %name, "skipping unrecognised config");
            }
            Verdict::Ignore | Verdict::Live => {}
        }
    }
    if removed > 0 {
        tracing::info!(removed, "swept orphaned node configs");
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
