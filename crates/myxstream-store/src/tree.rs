//! Directory-level operations for multi-file stores: creating a store directory,
//! listing entries, and removing directories without following symlinks.
//!
//! Every path is resolved below a trusted base with descriptor-relative
//! `O_NOFOLLOW` traversal (the symlink rule).

use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, fchmod, openat, statat, unlinkat};

use crate::StoreError;
use crate::fs::{MODE_0700, entry_type, parent, sync_directory};

/// What a directory entry is (symlinks are never followed).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// Anything else: a symlink, FIFO, socket or device.
    Other,
}

/// Creates `directory` (and any missing parents below `base`) with mode
/// `0700`, making each new entry durable in its parent.
///
/// # Errors
///
/// Returns [`StoreError`] for a path outside `base`, a symlink or
/// non-directory on the way, or an I/O failure.
pub fn ensure_directory(base: &Path, directory: &Path) -> Result<(), StoreError> {
    // `parent` creates every component above a (never created) child name.
    parent(base, &directory.join("entry"), true, MODE_0700).map(|_| ())
}

/// Lists the entries of `directory` below `base`, sorted by name. `None`
/// when the directory does not exist.
///
/// # Errors
///
/// Returns [`StoreError`] for unsafe traversal (a symlinked component) or
/// an I/O failure.
pub fn list_directory(
    base: &Path,
    directory: &Path,
) -> Result<Option<Vec<(OsString, EntryKind)>>, StoreError> {
    let Some(fd) = open_existing(base, directory)? else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    let mut reader = rustix::fs::Dir::read_from(&fd)
        .map_err(|error| StoreError::io("enumerate store directory", error))?;
    while let Some(entry) = reader.read() {
        let entry = entry.map_err(|error| StoreError::io("read store directory entry", error))?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        let kind = match entry_type(&fd, OsStr::from_bytes(name), entry.file_type())? {
            FileType::RegularFile => EntryKind::File,
            FileType::Directory => EntryKind::Directory,
            _ => EntryKind::Other,
        };
        entries.push((OsStr::from_bytes(name).to_os_string(), kind));
    }
    entries.sort();
    Ok(Some(entries))
}

/// Removes named regular files from `directory` through its retained
/// descriptor. Missing and non-regular names are left untouched.
///
/// # Errors
///
/// Returns a store error for unsafe traversal or failed inspection,
/// removal, or durability.
pub fn remove_regular_entries(
    base: &Path,
    directory: &Path,
    names: &[OsString],
) -> Result<usize, StoreError> {
    let Some(fd) = open_existing(base, directory)? else {
        return Ok(0);
    };
    let mut removed = 0_usize;
    for name in names {
        let regular = match statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
            Err(rustix::io::Errno::NOENT) => false,
            Err(error) => return Err(StoreError::io("inspect recovery file", error)),
        };
        if regular {
            unlinkat(&fd, name, AtFlags::empty())
                .map_err(|error| StoreError::io("remove recovery file", error))?;
            crate::fs::fault_point!(EntryUnlinked);
            removed = removed.saturating_add(1);
        }
    }
    if removed > 0 {
        sync_directory(&fd)?;
    }
    Ok(removed)
}

/// Removes an empty directory below `base` without following its final
/// component, then syncs its parent. `Ok(false)` means it was absent.
///
/// # Errors
///
/// Returns a store error for unsafe traversal, a non-directory target, a
/// non-empty directory, or a failed removal/barrier.
pub fn remove_empty_directory(base: &Path, directory: &Path) -> Result<bool, StoreError> {
    let location = match parent(base, directory, false, MODE_0700) {
        Ok(location) => location,
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    match open_directory(&location.fd, &location.name) {
        Ok(_) => {}
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(StoreError::NotDirectory);
        }
        Err(error) => return Err(StoreError::io("open recovery directory", error)),
    }
    unlinkat(&location.fd, &location.name, AtFlags::REMOVEDIR)
        .map_err(|error| StoreError::io("remove recovery directory", error))?;
    crate::fs::fault_point!(EntryUnlinked);
    sync_directory(&location.fd)?;
    Ok(true)
}

/// Removes one directory tree below `base` without following any symlink.
/// `Ok(false)` means the target was absent. The target must be a real
/// directory; a symlink or other file type is refused.
///
/// # Errors
///
/// Returns a store error for unsafe traversal, a non-directory target, or a
/// failed removal/durability barrier.
pub fn remove_tree(base: &Path, directory: &Path) -> Result<bool, StoreError> {
    let location = match parent(base, directory, false, MODE_0700) {
        Ok(location) => location,
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    match open_directory(&location.fd, &location.name) {
        Ok(_) => {}
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(StoreError::NotDirectory);
        }
        Err(error) => return Err(StoreError::io("open tree for removal", error)),
    }
    remove_tree_at(&location.fd, &location.name)?;
    sync_directory(&location.fd)?;
    Ok(true)
}

/// Opens `directory` below `base` without following symlinks; `None` when
/// it (or a parent) is missing.
fn open_existing(base: &Path, directory: &Path) -> Result<Option<OwnedFd>, StoreError> {
    let location = match parent(base, directory, false, MODE_0700) {
        Ok(location) => location,
        Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    match open_directory(&location.fd, &location.name) {
        Ok(fd) => Ok(Some(fd)),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => Err(StoreError::NotDirectory),
        Err(error) => Err(StoreError::io("open store directory", error)),
    }
}

fn open_directory(parent: &OwnedFd, name: &OsStr) -> Result<OwnedFd, rustix::io::Errno> {
    openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
}

/// Deletes the directory `name` in `parent` and everything below it, never
/// following a symlink (a symlink entry is unlinked, not traversed).
fn remove_tree_at(parent: &OwnedFd, name: &OsStr) -> Result<(), StoreError> {
    let fd = open_directory(parent, name)
        .map_err(|error| StoreError::io("open tree for removal", error))?;
    // Make the directory writable before unlinking its entries.
    fchmod(&fd, MODE_0700)
        .map_err(|error| StoreError::io("make directory writable for removal", error))?;
    let mut children = Vec::new();
    {
        let mut reader = rustix::fs::Dir::read_from(&fd)
            .map_err(|error| StoreError::io("enumerate tree for removal", error))?;
        while let Some(entry) = reader.read() {
            let entry = entry.map_err(|error| StoreError::io("read tree entry", error))?;
            let child = entry.file_name().to_bytes();
            if child == b"." || child == b".." {
                continue;
            }
            let name = OsStr::from_bytes(child);
            let is_directory = entry_type(&fd, name, entry.file_type())? == FileType::Directory;
            children.push((name.to_os_string(), is_directory));
        }
    }
    for (child, is_directory) in children {
        if is_directory {
            remove_tree_at(&fd, &child)?;
        } else {
            unlinkat(&fd, &child, AtFlags::empty())
                .map_err(|error| StoreError::io("remove tree file", error))?;
        }
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)
        .map_err(|error| StoreError::io("remove tree directory", error))
}

#[cfg(test)]
mod tests;
