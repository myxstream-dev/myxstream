//! The private atomic writer of the diagnostics reports,
//! shared by `myxstream diagnostics export|certify --output` and the
//! Settings **Export diagnostics…**: one
//! implementation, the stricter behaviour for both.
//!
//! 1. `lstat(dest)`: a symlink, or an existing entry that is not a regular
//!    file, is refused; an error other than "not found" is reported.
//! 2. The parent must resolve and be a directory.
//! 3. A fresh `.<name>.<unique>.tmp` beside it, mode `0600`, the JSON plus
//!    `\n`, flush, `fsync`, rename over `dest`. On any error the temporary
//!    file is removed.
//!
//! The callers keep their own wording ([`PrivateWriteError`] carries the
//! condition, not the text): the CLI's messages and the GUI's
//! fixed reason table.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Why a private write was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum PrivateWriteError {
    /// The destination is a symbolic link.
    #[error("the destination is a symbolic link")]
    Symlink,
    /// The destination exists and is not a regular file.
    #[error("the destination is not a regular file")]
    NotRegular,
    /// `lstat(dest)` failed with something other than "not found".
    #[error("cannot inspect the destination")]
    Inspect(#[source] std::io::Error),
    /// The parent directory does not resolve.
    #[error("the destination directory does not exist")]
    MissingParent,
    /// The parent resolves but is not a directory.
    #[error("the destination parent is not a directory")]
    ParentNotDirectory,
    /// Creating, writing, syncing or renaming the file failed.
    #[error("the file could not be written")]
    Write(#[source] std::io::Error),
}

/// Writes `json` and a newline to `dest` privately (`0600`) and
/// atomically; only a missing destination or an existing regular file is
/// replaced.
///
/// # Errors
///
/// [`PrivateWriteError`] for the refused destinations and failed writes.
pub fn write_private_json(dest: &Path, json: &str) -> Result<(), PrivateWriteError> {
    match std::fs::symlink_metadata(dest) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(PrivateWriteError::Symlink),
        Ok(meta) if !meta.file_type().is_file() => return Err(PrivateWriteError::NotRegular),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(PrivateWriteError::Inspect(error)),
    }
    let parent = match dest.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent = std::fs::canonicalize(parent).map_err(|_| PrivateWriteError::MissingParent)?;
    if !parent.is_dir() {
        return Err(PrivateWriteError::ParentNotDirectory);
    }
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (temporary, file) = create_temporary(&parent, &name).map_err(PrivateWriteError::Write)?;
    let written = fill(file, json).and_then(|()| std::fs::rename(&temporary, dest));
    if let Err(error) = written {
        let _removed = std::fs::remove_file(&temporary);
        return Err(PrivateWriteError::Write(error));
    }
    Ok(())
}

fn fill(mut file: File, json: &str) -> std::io::Result<()> {
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(json.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    file.sync_all()
}

/// `mkstemp(prefix=".<name>.", suffix=".tmp", dir=parent)`: an exclusive
/// create under a fresh name, retried on a collision.
fn create_temporary(parent: &Path, name: &str) -> std::io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let mut last = None;
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        let unique = format!(
            "{:x}{:x}{:x}",
            std::process::id(),
            nanos,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = parent.join(format!(".{name}.{unique}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::from(ErrorKind::AlreadyExists)))
}

#[cfg(test)]
mod tests;
