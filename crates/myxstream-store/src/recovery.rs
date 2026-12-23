use std::ffi::OsString;
use std::path::PathBuf;

use rustix::fs::{AtFlags, linkat};

use crate::StoreError;
use crate::atomic::stage;
use crate::fs::{
    MODE_0600, MODE_0777, Parent, fault_point, open_truncate, parent, random_hex, regular_entry,
    remove_if_present, sync_directory, sync_published_directory, write_sync_chmod,
};

/// Fresh `<Id>`s tried before a preservation gives up. Each is 128 random
/// bits, so a second attempt is already practically unreachable.
const FAILED_COPY_ATTEMPTS: usize = 8;

/// Preserves `bytes`, the current primary as reread under the store's
/// exclusive lock, byte for byte as a fresh write-once sibling
/// `<file>.failed-<Id>`, and makes the link durable.
///
/// The copy is mode `0600`, never replaces an existing name, and is never a
/// load candidate (no store reader opens it). Its size is bounded by the
/// caller's read of the primary, at the store's byte cap. `<Id>` is 32
/// lowercase hex characters, a valid `Id`.
pub(crate) fn preserve_failed(location: &Parent, bytes: &[u8]) -> Result<OsString, StoreError> {
    let staged = stage(location, bytes)?;
    let linked = link_fresh(location, &staged);
    // A staging name left by a failed removal is swept by the next commit
    // or restore under the same lock; it is never a load candidate.
    let _ = remove_if_present(&location.fd, &staged);
    let name = linked?;
    sync_directory(&location.fd)?;
    Ok(name)
}

fn link_fresh(location: &Parent, staged: &OsString) -> Result<OsString, StoreError> {
    fault_point!(FailedCopyStaged);
    for _ in 0..FAILED_COPY_ATTEMPTS {
        // clone: each attempt extends the retained target name with a fresh id.
        let mut name = location.name.clone();
        name.push(".failed-");
        name.push(random_hex()?);
        match linkat(&location.fd, staged, &location.fd, &name, AtFlags::empty()) {
            Ok(()) => {
                fault_point!(EntryLinked);
                fault_point!(FailedCopyLinked);
                return Ok(name);
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(StoreError::io("link preserved copy", error)),
        }
    }
    Err(StoreError::AlreadyExists)
}

/// Fixed-name write-once byte primitive.
#[derive(Debug)]
pub struct WriteOnce {
    base: PathBuf,
    path: PathBuf,
}

impl WriteOnce {
    /// Creates a writer for one write-once artefact at `path` below the
    /// trusted directory `base` (the symlink rule;
    /// [`crate::roots::trusted_base`]).
    #[must_use]
    pub fn new(base: impl Into<PathBuf>, path: impl Into<PathBuf>) -> Self {
        Self {
            base: base.into(),
            path: path.into(),
        }
    }

    /// Creates the artefact exactly once. `Ok(false)` means a regular artefact
    /// already existed or a concurrent writer won the hard-link race.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for unsafe objects or a failed required write,
    /// hard link, cleanup, or directory durability barrier.
    /// [`StoreError::DurabilityUncertain`] means the artefact already exists
    /// but its containing-directory barrier failed.
    pub fn write(&self, bytes: &[u8]) -> Result<bool, StoreError> {
        let location = parent(&self.base, &self.path, false, MODE_0777)?;
        if regular_entry(&location.fd, &location.name)? {
            return Ok(false);
        }
        // clone: the sibling temp name extends the retained target name.
        let mut temporary = location.name.clone();
        temporary.push(".temp");
        write_sync_chmod(
            open_truncate(&location.fd, &temporary, MODE_0600)?,
            bytes,
            MODE_0600,
        )?;
        let linked = match linkat(
            &location.fd,
            &temporary,
            &location.fd,
            &location.name,
            AtFlags::empty(),
        ) {
            Ok(()) => {
                fault_point!(EntryLinked);
                true
            }
            Err(rustix::io::Errno::EXIST) => {
                if !regular_entry(&location.fd, &location.name)? {
                    return Err(StoreError::NotRegularFile);
                }
                false
            }
            Err(error) => {
                let cleanup = remove_if_present(&location.fd, &temporary);
                cleanup?;
                return Err(StoreError::io("publish write-once artifact", error));
            }
        };
        remove_if_present(&location.fd, &temporary)?;
        sync_published_directory(&location.fd, "publishing write-once artifact")?;
        Ok(linked)
    }

    /// Returns the fixed sibling temporary name.
    #[must_use]
    pub fn temporary_name(&self) -> Option<OsString> {
        self.path.file_name().map(|name| {
            let mut result = name.to_os_string();
            result.push(".temp");
            result
        })
    }
}

#[cfg(test)]
mod tests;
